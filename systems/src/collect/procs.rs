//! Processes and which program they belong to.
//!
//! All processes are listed every sample. A process is identified by its
//! PID and start time, so a reused PID is a new process (edge case 5). A
//! program is all processes its rule matches plus their children, unless a
//! child matches another program itself (edge case 2).

use crate::programs::{Detection, Program};
use std::collections::{HashMap, HashSet};
use std::time::Instant;
#[cfg(windows)]
use sysinfo::UpdateKind;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Proc {
    pub pid: u32,
    /// Start time in seconds since the epoch.
    pub start: u64,
    pub parent: Option<u32>,
    /// Process name (Linux: at most 15 characters).
    pub name: String,
    pub exe: Option<String>,
    pub cmd: String,
    /// Flatpak application id, for sandboxed processes.
    pub flatpak: Option<String>,
    /// Application id of the systemd unit the desktop started it in (Linux).
    pub unit: Option<String>,
    /// Runs as the current user; others can only be watched.
    pub own: bool,
    /// Share of all processor cores in percent.
    pub cpu: f64,
    pub memory: u64,
    /// Bytes per second.
    pub read: f64,
    pub write: f64,
    pub gpu: Option<f64>,
    pub gpu_memory: Option<u64>,
}

impl Proc {
    /// Name shown in the "top programs" list.
    pub fn display_name(&self) -> String {
        if let Some(f) = &self.flatpak {
            return f.rsplit('.').next().unwrap_or(f).to_string();
        }
        self.exe
            .as_deref()
            .and_then(|e| std::path::Path::new(e).file_name())
            .and_then(|n| n.to_str())
            .map(str::to_string)
            .unwrap_or_else(|| self.name.clone())
    }
}

fn same(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// The app id in the command line of the process Steam starts a game with:
/// `reaper SteamLaunch AppId=1808500 -- …`.
pub fn steam_game(cmd: &str) -> Option<&str> {
    let id = cmd.split_once(" SteamLaunch AppId=")?.1.split(' ').next()?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

/// Whether a (resolved) rule matches a process. Rules by name never match
/// sandboxed processes, so a native program and its Flatpak with the same
/// name stay two programs (edge case 3).
pub fn matches(d: &Detection, p: &Proc) -> bool {
    match d {
        Detection::Flatpak(id) => p.flatpak.as_deref() == Some(id.as_str()),
        Detection::Exe(path) => p.exe.as_deref().is_some_and(|e| same(e, path)),
        Detection::ExeName(n) => {
            p.flatpak.is_none()
                && (p
                    .exe
                    .as_deref()
                    .and_then(|e| std::path::Path::new(e).file_name()?.to_str())
                    .is_some_and(|f| same(f, n))
                    || same(&p.name, n)
                    // Linux shortens process names to 15 characters.
                    || (n.len() > 15 && cfg!(unix) && p.name.len() == 15 && n.starts_with(&p.name) && (p.cmd.is_empty() || p.cmd.contains(n.as_str()))))
        }
        Detection::Name { name, args } => {
            p.flatpak.is_none()
                && same(&p.name, name)
                && args.as_deref().is_none_or(|a| p.cmd.contains(a))
        }
        Detection::Steam(id) => steam_game(&p.cmd) == Some(id),
        // Resolved to one of the others before matching.
        Detection::Desktop(_) => false,
    }
}

/// The program (index into `rules`) of each process.
pub fn assign(procs: &[Proc], rules: &[Option<Detection>]) -> HashMap<u32, usize> {
    let mut out: HashMap<u32, usize> = HashMap::new();
    for p in procs {
        if let Some(i) = rules
            .iter()
            .position(|r| r.as_ref().is_some_and(|r| matches(r, p)))
        {
            out.insert(p.pid, i);
        }
    }
    let by_pid: HashMap<u32, &Proc> = procs.iter().map(|p| (p.pid, p)).collect();
    let direct = out.clone();
    for p in procs {
        if direct.contains_key(&p.pid) {
            continue;
        }
        let mut cur = p.parent;
        for _ in 0..64 {
            let Some(pid) = cur else { break };
            if let Some(i) = direct.get(&pid) {
                out.insert(p.pid, *i);
                break;
            }
            cur = by_pid.get(&pid).and_then(|q| q.parent);
        }
    }
    out
}

/// The program files that belong to each program (index into `rules`): what
/// its rule matches, and children from the same folder. Another program it
/// starts, such as the browser, is not part of it.
#[cfg(any(windows, test))]
pub fn files(
    procs: &[Proc],
    assigned: &HashMap<u32, usize>,
    rules: &[Option<Detection>],
) -> Vec<(usize, String)> {
    let folder = |exe: &str| {
        let exe = exe.replace('\\', "/").to_lowercase();
        exe.rsplit_once('/').map(|(dir, _)| format!("{dir}/"))
    };
    let mut out = Vec::new();
    let mut children = Vec::new();
    for p in procs.iter().filter(|p| p.own) {
        let (Some(&i), Some(exe)) = (assigned.get(&p.pid), &p.exe) else {
            continue;
        };
        if rules[i].as_ref().is_some_and(|r| matches(r, p)) {
            out.push((i, exe.clone()));
        } else {
            children.push((i, exe.clone()));
        }
    }
    let folders: Vec<(usize, String)> = out
        .iter()
        .filter_map(|(i, exe)| Some((*i, folder(exe)?)))
        // Everything of Windows itself shares these folders.
        .filter(|(_, dir)| !dir.contains(":/windows/"))
        .collect();
    children.retain(|(i, exe)| {
        folder(exe).is_some_and(|dir| folders.iter().any(|(j, f)| i == j && dir.starts_with(f)))
    });
    out.extend(children);
    out
}

/// Sums of a program's processes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Totals {
    pub cpu: f64,
    pub memory: u64,
    pub read: f64,
    pub write: f64,
    pub gpu: Option<f64>,
    pub gpu_memory: Option<u64>,
    /// `(pid, start time)` of every process.
    pub pids: Vec<(u32, u64)>,
    /// Those of the own user. Only they make the program run: everybody can
    /// give a process any name.
    pub own: Vec<(u32, u64)>,
    /// Some process runs as another user.
    pub foreign: bool,
}

pub fn totals(procs: &[Proc], assigned: &HashMap<u32, usize>, programs: usize) -> Vec<Totals> {
    let mut out = vec![Totals::default(); programs];
    for p in procs {
        let Some(&i) = assigned.get(&p.pid) else {
            continue;
        };
        let t = &mut out[i];
        t.cpu += p.cpu;
        t.memory += p.memory;
        t.read += p.read;
        t.write += p.write;
        if let Some(g) = p.gpu {
            *t.gpu.get_or_insert(0.0) += g;
        }
        if let Some(g) = p.gpu_memory {
            *t.gpu_memory.get_or_insert(0) += g;
        }
        t.pids.push((p.pid, p.start));
        t.foreign |= !p.own;
        if p.own {
            t.own.push((p.pid, p.start));
        }
    }
    for t in &mut out {
        t.pids.sort();
        t.own.sort();
    }
    out
}

/// Lists the processes; keeps state between scans for the rates.
pub struct Tracker {
    sys: System,
    last: Option<Instant>,
    cleaned: Instant,
    cores: f64,
    own_uid: Option<String>,
    /// Processor time (CPU milliseconds) of the processes read at the last
    /// scan, and when. sysinfo's own load stays 0 for a process that had
    /// used no processor time at its first reading.
    times: HashMap<u32, (u64, Instant)>,
    /// What tells the known processes apart, and how often it was read.
    #[cfg(unix)]
    known: HashMap<u32, (Proc, u8)>,
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

/// A new process is read this often: right after its start it can still
/// have the program file and the unit of the one that started it.
#[cfg(unix)]
const SETTLED: u8 = 4;
/// Processes whose values are no longer read are forgotten this often.
const CLEAN_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

impl Tracker {
    pub fn new() -> Self {
        let sys = System::new().expect("system information is supported");
        // `sys` has no list of processors: only processes are refreshed.
        let cores = std::thread::available_parallelism().map_or(1.0, |n| n.get() as f64);
        Self {
            sys,
            last: None,
            cleaned: Instant::now(),
            cores,
            own_uid: own_uid(),
            times: HashMap::new(),
            #[cfg(unix)]
            known: HashMap::new(),
        }
    }

    /// Lists all processes. Load, memory, disk and graphics are read for
    /// `watched` (the processes of programs) and, with `all_values`, for
    /// every process; otherwise only new processes are read once, which
    /// keeps the service light in the background.
    pub fn scan(&mut self, watched: &[u32], all_values: bool) -> Vec<Proc> {
        let now = Instant::now();
        let elapsed = self
            .last
            .map(|l| now.duration_since(l).as_secs_f64())
            .filter(|s| *s > 0.0)
            .unwrap_or(1.0);
        self.last = Some(now);
        let mut procs = self.identities();
        let watched: HashSet<u32> = watched.iter().copied().collect();
        let values_for: Vec<Pid> = procs
            .iter()
            .filter(|p| all_values || watched.contains(&p.pid))
            .map(|p| Pid::from_u32(p.pid))
            .collect();
        if now.duration_since(self.cleaned) >= CLEAN_INTERVAL {
            self.cleaned = now;
            self.sys.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing(),
            );
        }
        if !values_for.is_empty() {
            let mut kind = ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .with_disk_usage();
            if !watched.is_empty() {
                kind = kind.with_gpu_usage().with_gpu_memory();
            }
            self.sys
                .refresh_processes_specifics(ProcessesToUpdate::Some(&values_for), true, kind);
        }
        let mut times = HashMap::with_capacity(values_for.len());
        for p in &mut procs {
            let Some(s) = self.sys.process(Pid::from_u32(p.pid)) else {
                continue;
            };
            if !all_values && !watched.contains(&p.pid) {
                continue;
            }
            let disk = s.disk_usage();
            let time = s.accumulated_cpu_time();
            p.cpu = match self.times.get(&p.pid) {
                Some(&(before, at)) => {
                    let ms = now.duration_since(at).as_secs_f64() * 1000.0;
                    let used = time.saturating_sub(before) as f64;
                    if ms > 0.0 {
                        (used / ms * 100.0 / self.cores).min(100.0)
                    } else {
                        0.0
                    }
                }
                None => 0.0,
            };
            times.insert(p.pid, (time, now));
            p.memory = s.memory();
            p.read = disk.read_bytes as f64 / elapsed;
            p.write = disk.written_bytes as f64 / elapsed;
            if watched.contains(&p.pid) {
                p.gpu = s.gpu_usage().map(f64::from);
                p.gpu_memory = s.gpu_memory();
            }
        }
        self.times = times;
        procs
    }

    /// The processes, each read once: new ones are read, ended ones dropped.
    #[cfg(unix)]
    fn identities(&mut self) -> Vec<Proc> {
        let mut present = HashSet::new();
        for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            if let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) {
                present.insert(pid);
            }
        }
        self.known.retain(|pid, _| present.contains(pid));
        let own = self.own_uid.clone();
        present
            .into_iter()
            .filter_map(|pid| {
                if let Some((p, SETTLED)) = self.known.get(&pid) {
                    return Some(p.clone());
                }
                let p = read_proc(pid, own.as_deref())?;
                let known = self.known.entry(pid).or_insert((p.clone(), 0));
                *known = (p.clone(), known.1 + 1);
                Some(p)
            })
            .collect()
    }

    /// The processes from one snapshot of the system.
    #[cfg(windows)]
    fn identities(&mut self) -> Vec<Proc> {
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_exe(UpdateKind::OnlyIfNotSet)
                .with_cmd(UpdateKind::OnlyIfNotSet)
                .with_user(UpdateKind::OnlyIfNotSet),
        );
        let own = self.own_uid.clone();
        self.sys
            .processes()
            .iter()
            .map(|(pid, p)| Proc {
                pid: pid.as_u32(),
                start: p.start_time(),
                parent: p.parent().map(|x| x.as_u32()),
                name: p.name().to_string_lossy().into_owned(),
                exe: p.exe().map(|e| e.to_string_lossy().into_owned()),
                cmd: p
                    .cmd()
                    .iter()
                    .map(|c| c.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(" "),
                own: matches!((&own, p.user_id()), (Some(o), Some(u)) if u.to_string() == *o),
                ..Proc::default()
            })
            .collect()
    }
}

/// Reads what tells a process apart from `/proc/<pid>`; `None` when it
/// ended meanwhile. Program file and Flatpak are only readable for own
/// processes (edge case 6).
#[cfg(unix)]
fn read_proc(pid: u32, own_uid: Option<&str>) -> Option<Proc> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let dir = std::path::PathBuf::from(format!("/proc/{pid}"));
    let stat = parse_stat(&std::fs::read_to_string(dir.join("stat")).ok()?)?;
    let uid = std::fs::metadata(&dir).ok()?.uid();
    let own = own_uid == Some(uid.to_string().as_str());
    // A process decides how long its command line is.
    let mut cmd = Vec::new();
    if let Ok(f) = std::fs::File::open(dir.join("cmdline")) {
        let _ = f.take(4096).read_to_end(&mut cmd);
    }
    let cmd = String::from_utf8_lossy(&cmd)
        .split('\0')
        .filter(|a| !a.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    Some(Proc {
        pid,
        start: stat.start,
        parent: Some(stat.parent).filter(|p| *p != 0),
        name: stat.name,
        exe: std::fs::read_link(dir.join("exe")).ok().map(|e| {
            e.to_string_lossy()
                .trim_end_matches(" (deleted)")
                .to_string()
        }),
        cmd,
        flatpak: if own { flatpak_id(pid) } else { None },
        unit: std::fs::read_to_string(dir.join("cgroup"))
            .ok()
            .filter(|_| own)
            .and_then(|c| crate::active::unit_app(c.trim().rsplit('/').next()?)),
        own,
        ..Proc::default()
    })
}

#[cfg(any(unix, test))]
struct Stat {
    name: String,
    parent: u32,
    /// Start in clock ticks after boot.
    start: u64,
}

/// `/proc/<pid>/stat`: the name is in parentheses and may contain spaces
/// and parentheses itself, so the fields count from the last `)`.
#[cfg(any(unix, test))]
fn parse_stat(text: &str) -> Option<Stat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let name = text.get(open + 1..close)?.to_string();
    let f: Vec<&str> = text.get(close + 2..)?.split_whitespace().collect();
    // After the name: state (3), ppid (4) … starttime (22).
    Some(Stat {
        name,
        parent: f.get(1)?.parse().ok()?,
        start: f.get(19)?.parse().ok()?,
    })
}

#[cfg(unix)]
fn own_uid() -> Option<String> {
    // SAFETY: getuid cannot fail.
    Some(unsafe { libc::getuid() }.to_string())
}

#[cfg(windows)]
fn own_uid() -> Option<String> {
    let pid = sysinfo::get_current_pid().ok()?;
    let mut s = System::new().ok()?;
    s.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        false,
        ProcessRefreshKind::nothing().with_user(UpdateKind::Always),
    );
    s.process(pid)?.user_id().map(|u| u.to_string())
}

/// The Flatpak application of a sandboxed process.
#[cfg(unix)]
fn flatpak_id(pid: u32) -> Option<String> {
    let info = foreign_text(&format!("/proc/{pid}/root/.flatpak-info"))?;
    let id = parse_flatpak_info(&info)?;
    Detection::Flatpak(id.clone()).validate().ok().map(|()| id)
}

/// The start of a small file whose folder a program in a container fills: no
/// link, no pipe that waits, no endless file.
#[cfg(unix)]
fn foreign_text(path: &str) -> Option<String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = Vec::new();
    file.take(16 << 10).read_to_end(&mut text).ok()?;
    Some(String::from_utf8_lossy(&text).into_owned())
}

#[cfg(any(unix, test))]
pub(crate) fn parse_flatpak_info(text: &str) -> Option<String> {
    let mut in_app = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_app = line == "[Application]";
        } else if in_app && let Some(name) = line.strip_prefix("name=") {
            return Some(name.trim().to_string());
        }
    }
    None
}

/// The rules of the programs, with desktop entries resolved to the program
/// they start.
pub fn resolve_rules(programs: &[Program]) -> Vec<Option<Detection>> {
    programs
        .iter()
        .map(|p| match p.detection()? {
            Detection::Desktop(id) => super::apps::resolve_desktop(id),
            other => Some(other.clone()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_has_its_own_files_only() {
        let game = r"C:\Games\Quest\quest.exe";
        let mut stranger = proc(5, Some(1), "other.exe", r"C:\Games\Quest\other.exe", None);
        stranger.own = false;
        let procs = [
            proc(1, None, "quest.exe", game, None),
            proc(2, Some(1), "help.exe", r"c:\games\quest\bin\help.exe", None),
            proc(
                3,
                Some(1),
                "firefox.exe",
                r"C:\Program Files\Firefox\firefox.exe",
                None,
            ),
            proc(4, Some(1), "x.exe", r"C:\Games\Quest 2\x.exe", None),
            stranger,
        ];
        let rules = [Some(Detection::Exe(game.into()))];
        let assigned = assign(&procs, &rules);
        assert_eq!(assigned.len(), 5);
        let files: Vec<String> = files(&procs, &assigned, &rules)
            .into_iter()
            .map(|(_, f)| f)
            .collect();
        assert_eq!(files, [game, r"c:\games\quest\bin\help.exe"]);
    }

    #[cfg(unix)]
    #[test]
    fn files_of_a_container_are_read_with_care() {
        let dir = std::env::temp_dir().join(format!("tuxhub-foreign-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let at = |name: &str| dir.join(name).to_string_lossy().into_owned();
        std::fs::write(at("big"), "x".repeat(1 << 20)).unwrap();
        assert_eq!(foreign_text(&at("big")).unwrap().len(), 16 << 10);
        std::os::unix::fs::symlink(at("big"), at("link")).unwrap();
        assert_eq!(foreign_text(&at("link")), None);
        let pipe = std::process::Command::new("mkfifo")
            .arg(at("pipe"))
            .status();
        assert!(pipe.unwrap().success());
        assert_eq!(foreign_text(&at("pipe")), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn processes_of_others_do_not_make_a_program_run() {
        let mut other = proc(1, None, "game", "", None);
        other.own = false;
        let rules = [Some(Detection::ExeName("game".into()))];
        let procs = [other, proc(2, None, "game", "/x/game", None)];
        let one = totals(&procs[..1], &assign(&procs[..1], &rules), 1);
        assert!(one[0].foreign && one[0].pids.len() == 1 && one[0].own.is_empty());
        let both = totals(&procs, &assign(&procs, &rules), 1);
        assert_eq!((both[0].pids.len(), both[0].own.len()), (2, 1));
    }

    fn proc(pid: u32, parent: Option<u32>, name: &str, exe: &str, flatpak: Option<&str>) -> Proc {
        Proc {
            pid,
            start: 100 + u64::from(pid),
            parent,
            name: name.into(),
            exe: (!exe.is_empty()).then(|| exe.to_string()),
            flatpak: flatpak.map(str::to_string),
            own: true,
            cpu: 1.0,
            memory: 10,
            ..Proc::default()
        }
    }

    /// `claude-desktop-2` and `claude-desktop-unofficial` are both shortened
    /// to the same process name; the command line tells them apart.
    #[cfg(unix)]
    #[test]
    fn shortened_names_are_checked_with_the_command_line() {
        let mut p = proc(1, None, "claude-desktop-", "/usr/bin/bash", None);
        p.cmd = "bash /usr/bin/claude-desktop-unofficial".into();
        let rule = |n: &str| Detection::ExeName(n.into());
        assert!(matches(&rule("claude-desktop-unofficial"), &p));
        assert!(!matches(&rule("claude-desktop-2"), &p));
    }

    /// One busy thread is a share of all cores, not of one.
    #[cfg(unix)]
    #[test]
    fn processor_load_is_the_share_of_all_cores() {
        let cores = std::thread::available_parallelism().unwrap().get() as f64;
        let busy = |ms| {
            let end = Instant::now() + std::time::Duration::from_millis(ms);
            while Instant::now() < end {}
        };
        let (me, mut t) = (std::process::id(), Tracker::new());
        t.scan(&[me], false);
        busy(500);
        let procs = t.scan(&[me], false);
        let cpu = procs.iter().find(|p| p.pid == me).unwrap().cpu;
        assert!(cpu > 0.0 && cpu <= 101.0, "{cpu} % on {cores} cores");
        assert_eq!(t.cores, cores);
    }

    /// A process that had used no processor time yet at the first scan
    /// still gets its load at the second one.
    #[cfg(unix)]
    #[test]
    fn load_of_a_process_that_started_idle() {
        // The shell sleeps first, then counts with builtins only, so the
        // load is its own and not that of child processes.
        let mut child = std::process::Command::new("sh")
            .args([
                "-c",
                "sleep 0.3; i=0; while [ $i -lt 100000000 ]; do i=$((i+1)); done",
            ])
            .spawn()
            .unwrap();
        let pid = child.id();
        let mut t = Tracker::new();
        t.scan(&[pid], false);
        std::thread::sleep(std::time::Duration::from_millis(1300));
        let procs = t.scan(&[pid], false);
        let _ = child.kill();
        let _ = child.wait();
        let cpu = procs.iter().find(|p| p.pid == pid).unwrap().cpu;
        assert!(cpu > 0.0 && cpu <= 101.0, "{cpu} %");
    }

    /// Edge cases 2 and 3.
    #[test]
    fn instances_and_children_count_to_their_program() {
        let procs = vec![
            proc(1, None, "systemd", "/usr/lib/systemd/systemd", None),
            proc(10, Some(1), "steam", "/usr/bin/steam", None),
            proc(
                11,
                Some(10),
                "steamwebhelper",
                "/usr/bin/steamwebhelper",
                None,
            ),
            // A game started by Steam that is a program of its own.
            proc(12, Some(10), "cs2", "/games/cs2", None),
            proc(13, Some(12), "cs2-helper", "/games/helper", None),
            proc(
                20,
                Some(1),
                "discord",
                "/app/discord/Discord",
                Some("com.discordapp.Discord"),
            ),
            proc(21, Some(1), "discord", "/opt/discord/Discord", None),
            proc(22, Some(1), "steam", "/usr/bin/steam", None),
        ];
        let rules = vec![
            Some(Detection::ExeName("steam".into())),
            Some(Detection::Exe("/games/cs2".into())),
            Some(Detection::Flatpak("com.discordapp.Discord".into())),
            Some(Detection::Name {
                name: "discord".into(),
                args: None,
            }),
            None,
        ];
        let a = assign(&procs, &rules);
        assert_eq!(a.get(&1), None);
        assert_eq!((a[&10], a[&11], a[&22]), (0, 0, 0));
        assert_eq!((a[&12], a[&13]), (1, 1));
        assert_eq!((a[&20], a[&21]), (2, 3));
        let t = totals(&procs, &a, rules.len());
        assert_eq!(t[0].pids.len(), 3);
        assert_eq!(t[0].memory, 30);
        assert_eq!(t[4], Totals::default());
    }

    #[test]
    fn long_names_match_the_shortened_process_name() {
        let p = proc(5, None, "steamwebhelper", "", None);
        assert!(matches(&Detection::ExeName("steamwebhelper".into()), &p));
        let shortened = proc(6, None, "gamescope-sessi", "", None);
        assert!(
            matches(&Detection::ExeName("gamescope-session".into()), &shortened) || cfg!(windows)
        );
    }

    #[test]
    fn stat_lines_with_odd_names_are_read() {
        let line = "1234 (Web (Content) x) S 1000 1234 1234 0 -1 4194560 1 0 0 0 5 3 0 0 20 0 9 0 98765 1 2 3";
        let s = parse_stat(line).unwrap();
        assert_eq!(
            (s.name.as_str(), s.parent, s.start),
            ("Web (Content) x", 1000, 98765)
        );
        assert!(parse_stat("garbage").is_none());
    }

    #[test]
    fn flatpak_info_names_the_application() {
        let text =
            "[Application]\nname=com.discordapp.Discord\nruntime=x\n\n[Instance]\nname=nope\n";
        assert_eq!(
            parse_flatpak_info(text).as_deref(),
            Some("com.discordapp.Discord")
        );
        assert_eq!(parse_flatpak_info("[Instance]\nname=x"), None);
    }

    #[test]
    fn the_tracker_finds_this_test() {
        let mut t = Tracker::new();
        let me = std::process::id();
        let procs = t.scan(&[], true);
        let p = procs.iter().find(|p| p.pid == me).expect("own process");
        assert!(p.own);
        assert!(p.memory > 0);
    }
}
