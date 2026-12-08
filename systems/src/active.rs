//! What runs right now: every process belongs to one program, so the list
//! shows "Firefox" once and not its thirty processes.
//!
//! Programs that are not watched have the id `live:<key>`. It is the same
//! as long as the program runs and is never stored.

use crate::collect::apps::MenuApp;
use crate::collect::procs::{self, Proc};
use crate::programs::{Detection, Program};
use std::collections::{BTreeMap, HashMap};

pub const LIVE: &str = "live:";

/// Programs that run other programs: a menu entry that starts one of them
/// says nothing about its other processes.
const RUNNERS: [&str; 24] = [
    "ash",
    "bash",
    "busybox",
    "bwrap",
    "cmd.exe",
    "dash",
    "electron",
    "env",
    "fish",
    "flatpak",
    "gjs",
    "java",
    "javaw.exe",
    "ksh",
    "mono",
    "node",
    "perl",
    "pkexec",
    "powershell.exe",
    "ruby",
    "sh",
    "sudo",
    "xdg-open",
    "zsh",
];

/// A running program.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Group {
    /// Program id, or `live:<key>` if it is not in the list of programs.
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    /// A program someone opened, not a service in the background.
    pub app: bool,
    /// Finds the program again; `None` if nothing tells it apart.
    pub rule: Option<Detection>,
    pub command: Vec<String>,
    pub pids: Vec<u32>,
}

/// What a process belongs to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    /// Index into the programs.
    Program(usize),
    Steam(String),
    /// Path of a Windows program that runs under Wine.
    Wine(String),
    /// Index into the menu.
    Menu(usize),
    Flatpak(String),
    /// Program file or process name.
    Process(String),
}

/// The application id in the name of a systemd unit of the desktop, such as
/// `app-flatpak-com.discordapp.Discord-2723.scope`, `app-steam@77c1.service`.
pub fn unit_app(unit: &str) -> Option<String> {
    let name = unit.strip_prefix("app-")?;
    let id = match name.strip_suffix(".scope") {
        Some(n) => n.rsplit_once('-')?.0,
        None => name.strip_suffix(".service")?.split('@').next()?,
    };
    // A launcher may come first; `-` inside the id is written as `\x2d`.
    let id = id.rsplit('-').next()?.replace("\\x2d", "-");
    (!id.is_empty()).then_some(id)
}

/// The Windows program a Wine process runs, except those of Windows itself.
fn wine_program(p: &Proc) -> Option<&str> {
    let runner = file_name(p.exe.as_deref()?);
    if cfg!(windows) || !runner.starts_with("wine") {
        return None;
    }
    let lower = p.cmd.to_ascii_lowercase();
    let path = p.cmd.get(..lower.find(".exe")? + 4)?;
    let inside = path.get(1..3) == Some(":\\") && !lower.starts_with("c:\\windows\\");
    inside.then_some(path)
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn without_exe(name: &str) -> &str {
    let end = name.len().saturating_sub(4);
    match name.get(end..) {
        Some(e) if e.eq_ignore_ascii_case(".exe") => &name[..end],
        _ => name,
    }
}

/// The folder name of a Steam game in a command line.
fn steam_folder(cmd: &str) -> Option<&str> {
    let folder = cmd.rsplit_once("/steamapps/common/")?.1.split('/').next()?;
    let tool = folder.starts_with("Proton") || folder.starts_with("SteamLinuxRuntime");
    (!folder.is_empty() && !tool).then_some(folder)
}

/// Whether a program file only runs other programs, such as `bash`.
pub fn is_runner(file: &str) -> bool {
    let f = file_name(file);
    let versioned = ["node-", "python", "wine"];
    RUNNERS.contains(&f) || versioned.iter().any(|v| f.starts_with(v))
}

fn runs_others(rule: &Detection) -> bool {
    matches!(rule, Detection::Exe(f) | Detection::ExeName(f) if is_runner(f))
}

/// The menu entry for a process: of several for the same program the
/// visible one with the shortest command.
fn menu_of(p: &Proc, menu: &[MenuApp]) -> Option<usize> {
    let fits = |m: &MenuApp| {
        !matches!(m.rule, Detection::Steam(_))
            && !runs_others(&m.rule)
            && procs::matches(&m.rule, p)
    };
    let found = menu.iter().enumerate().filter(|(_, m)| fits(m));
    found
        .min_by_key(|(_, m)| (m.hidden, m.command.len()))
        .map(|(i, _)| i)
}

/// Groups the processes. `assigned` are those of `programs`, by index.
pub fn groups(
    list: &[Proc],
    assigned: &HashMap<u32, usize>,
    programs: &[Program],
    menu: &[MenuApp],
) -> Vec<Group> {
    let by_pid: HashMap<u32, &Proc> = list.iter().map(|p| (p.pid, p)).collect();
    let ancestors = |p: &Proc| {
        let next = |q: &&Proc| by_pid.get(&q.parent?).copied();
        std::iter::successors(by_pid.get(&p.pid).copied(), next)
            .take(64)
            .collect::<Vec<_>>()
    };
    let own_menu: HashMap<u32, usize> = list
        .iter()
        .filter(|p| p.own)
        .filter_map(|p| Some((p.pid, menu_of(p, menu)?)))
        .collect();
    // The menu entry of each unit: by its id, or by a process that was not
    // started by another one of the unit. Hidden entries come last: some
    // programs have one for the start at login next to the visible one.
    let mut units: HashMap<&str, usize> = HashMap::new();
    for hidden in [false, true] {
        for p in list {
            let Some(unit) = p.unit.as_deref().filter(|u| !units.contains_key(u)) else {
                continue;
            };
            let parent = p.parent.and_then(|q| by_pid.get(&q));
            let first = parent.is_none_or(|q| q.unit != p.unit);
            let by_process = || own_menu.get(&p.pid).copied().filter(|_| first);
            let same = |m: &MenuApp| m.id.eq_ignore_ascii_case(unit) && m.hidden == hidden;
            let found = menu.iter().position(same).or_else(by_process);
            if let Some(i) = found.filter(|i| menu[*i].hidden == hidden) {
                units.insert(unit, i);
            }
        }
    }
    // Helpers around a watched program, such as the sandbox of a Flatpak,
    // belong to it as well.
    let program_of = |m: usize| {
        programs.iter().position(|p| {
            p.menu_entry().as_deref() == Some(&menu[m].id) || p.detection() == Some(&menu[m].rule)
        })
    };
    let programs_of_menu: Vec<Option<usize>> = (0..menu.len()).map(program_of).collect();
    let mut found: BTreeMap<Key, Vec<&Proc>> = BTreeMap::new();
    for p in list {
        // Threads of the Linux kernel are no programs.
        if cfg!(unix) && p.exe.is_none() && (p.pid == 2 || p.parent == Some(2)) {
            continue;
        }
        let key = if let Some(i) = assigned.get(&p.pid) {
            Key::Program(*i)
        } else if !p.own {
            Key::Process(p.exe.clone().unwrap_or_else(|| p.name.clone()))
        } else {
            let line = ancestors(p);
            let flatpak = |id: &String| {
                let rule = Detection::Flatpak(id.clone());
                let entry = menu.iter().position(|m| m.rule == rule);
                entry.map_or(Key::Flatpak(id.clone()), Key::Menu)
            };
            let key = line
                .iter()
                .find_map(|q| procs::steam_game(&q.cmd))
                .map(|id| Key::Steam(id.to_string()))
                .or_else(|| wine_program(p).map(|w| Key::Wine(w.to_string())))
                .or_else(|| p.flatpak.as_ref().map(flatpak))
                .or_else(|| own_menu.get(&p.pid).map(|i| Key::Menu(*i)))
                .or_else(|| units.get(p.unit.as_deref()?).map(|i| Key::Menu(*i)))
                .or_else(|| {
                    let mut above = line.iter().skip(1);
                    above
                        .find_map(|q| own_menu.get(&q.pid))
                        .map(|i| Key::Menu(*i))
                })
                .unwrap_or_else(|| Key::Process(p.exe.clone().unwrap_or_else(|| p.name.clone())));
            match key {
                Key::Menu(m) => programs_of_menu[m].map_or(Key::Menu(m), Key::Program),
                other => other,
            }
        };
        found.entry(key).or_default().push(p);
    }
    found
        .into_iter()
        .map(|(key, procs)| describe(key, &procs, programs, menu))
        .collect()
}

fn describe(key: Key, list: &[&Proc], programs: &[Program], menu: &[MenuApp]) -> Group {
    let pids = list.iter().map(|p| p.pid).collect();
    let live = |kind: &str, value: &str| format!("{LIVE}{kind}:{value}");
    match key {
        Key::Program(i) => {
            let p = &programs[i];
            // The services of tuxhub tools run all the time.
            let mut own = list
                .iter()
                .filter(|q| p.detection().is_some_and(|r| procs::matches(r, q)));
            let tool = p.hub_key.as_deref().is_some_and(|k| k.starts_with("tool."));
            Group {
                id: p.id.clone(),
                name: p.name.clone(),
                icon: p.icon.clone(),
                app: !(tool && own.all(|p| p.cmd.ends_with(" daemon"))),
                rule: p.detection().cloned(),
                command: p.command.clone(),
                pids,
            }
        }
        Key::Steam(id) => {
            let rule = Detection::Steam(id.clone());
            let entry = menu.iter().find(|m| m.rule == rule);
            let folder = list.iter().find_map(|p| steam_folder(&p.cmd));
            let link = format!("steam://rungameid/{id}");
            Group {
                name: entry
                    .map(|m| m.name.clone())
                    .or(folder.map(str::to_string))
                    .unwrap_or_else(|| format!("Steam {id}")),
                icon: entry.and_then(|m| m.icon.clone()),
                id: live("steam", &id),
                app: true,
                rule: Some(rule),
                command: entry.map_or_else(|| vec!["steam".into(), link], |m| m.command.clone()),
                pids,
            }
        }
        Key::Wine(path) => {
            let rule = list.iter().find(|p| p.flatpak.is_none());
            Group {
                id: live("wine", &path),
                name: without_exe(file_name(&path)).to_string(),
                app: true,
                rule: rule.map(|p| Detection::Name {
                    name: p.name.clone(),
                    args: Some(path.clone()),
                }),
                pids,
                ..Group::default()
            }
        }
        Key::Menu(i) => {
            let m = &menu[i];
            // The entry may start a script with another name than its
            // process: then the program file finds it again.
            let direct = list.iter().any(|p| procs::matches(&m.rule, p)) && !runs_others(&m.rule);
            let exe = || {
                let pids: Vec<u32> = list.iter().map(|p| p.pid).collect();
                let first = |p: &&&Proc| !p.parent.is_some_and(|q| pids.contains(&q));
                let mut files = list.iter().filter(first).filter_map(|p| p.exe.clone());
                files.find(|e| !is_runner(e)).map(Detection::Exe)
            };
            Group {
                id: live("app", &m.id),
                name: m.name.clone(),
                icon: m.icon.clone(),
                app: !m.hidden,
                rule: if direct { Some(m.rule.clone()) } else { exe() },
                command: m.command.clone(),
                pids,
            }
        }
        Key::Flatpak(id) => Group {
            name: id.rsplit('.').next().unwrap_or(&id).to_string(),
            id: live("flatpak", &id),
            rule: Some(Detection::Flatpak(id)),
            pids,
            ..Group::default()
        },
        Key::Process(file) => {
            let rule = Detection::Exe(file.clone());
            Group {
                name: without_exe(file_name(&file)).to_string(),
                id: live("process", &file),
                rule: Some(rule).filter(|r| r.validate().is_ok() && !runs_others(r)),
                pids,
                ..Group::default()
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn proc(pid: u32, parent: u32, exe: &str, cmd: &str) -> Proc {
        Proc {
            pid,
            parent: Some(parent),
            name: file_name(exe).chars().take(15).collect(),
            exe: (!exe.is_empty()).then(|| exe.to_string()),
            cmd: cmd.into(),
            own: true,
            ..Proc::default()
        }
    }

    fn unit(p: Proc, name: &str) -> Proc {
        Proc {
            unit: unit_app(name),
            ..p
        }
    }

    fn entry(id: &str, name: &str, rule: Detection) -> MenuApp {
        MenuApp {
            id: id.into(),
            name: name.into(),
            icon: None,
            hidden: false,
            rule,
            command: vec![id.into()],
        }
    }

    fn exe(path: &str) -> Detection {
        Detection::Exe(path.into())
    }

    fn run(list: &[Proc], menu: &[MenuApp]) -> Vec<Group> {
        groups(list, &HashMap::new(), &[], menu)
    }

    fn named<'a>(groups: &'a [Group], name: &str) -> &'a Group {
        let found = groups.iter().find(|g| g.name == name);
        found.unwrap_or_else(|| panic!("no {name} in {groups:#?}"))
    }

    #[test]
    fn reads_the_app_of_a_unit() {
        for (name, id) in [
            (
                "app-flatpak-com.discordapp.Discord-2723896633.scope",
                Some("com.discordapp.Discord"),
            ),
            (
                "app-com.anthropic.Claude-37922.scope",
                Some("com.anthropic.Claude"),
            ),
            (
                r"app-claude\x2ddesktop@77c1f88e.service",
                Some("claude-desktop"),
            ),
            (
                "app-io.github.sirsnolte.tuxhub@autostart.service",
                Some("io.github.sirsnolte.tuxhub"),
            ),
            ("app-gnome-firefox-12.scope", Some("firefox")),
            ("pipewire.service", None),
            ("app-.scope", None),
            ("app-@x.service", None),
        ] {
            assert_eq!(unit_app(name).as_deref(), id, "{name}");
        }
    }

    /// A browser is one program, whatever its processes are called.
    #[test]
    fn a_unit_is_one_program() {
        let menu = [entry(
            "claude-desktop",
            "Claude",
            exe("/usr/lib/claude/claude-desktop"),
        )];
        let scope = "app-com.anthropic.Claude-1.scope";
        let g = run(
            &[
                unit(proc(9, 1, "/usr/bin/node", "node"), scope),
                unit(proc(10, 1, "/usr/lib/claude/claude-desktop", ""), scope),
                unit(proc(11, 9, "/usr/bin/bash", "bash"), scope),
            ],
            &menu,
        );
        // The unit is known after its second process.
        assert_eq!(g.len(), 1, "{g:#?}");
        assert_eq!(
            (g[0].name.as_str(), g[0].app, g[0].pids.len()),
            ("Claude", true, 3)
        );
        assert_eq!(g[0].id, "live:app:claude-desktop");
    }

    /// A program started from another one does not take over its unit.
    #[test]
    fn a_child_does_not_name_the_unit() {
        let menu = [entry("kate", "Kate", exe("/usr/bin/kate"))];
        let scope = "app-unknown-1.scope";
        let g = run(
            &[
                unit(proc(10, 1, "/opt/unknown", ""), scope),
                unit(proc(11, 10, "/usr/bin/kate", ""), scope),
            ],
            &menu,
        );
        assert_eq!(named(&g, "Kate").pids, [11]);
        assert_eq!(named(&g, "unknown").pids, [10]);
    }

    /// The hidden entry for the start at login does not hide the program.
    #[test]
    fn visible_entries_come_first() {
        let mut login = entry("org.example.hub", "Hub", exe("/usr/bin/hub-login"));
        login.hidden = true;
        let menu = [login, entry("hub", "Hub", exe("/usr/bin/hub"))];
        let service = "app-org.example.hub@autostart.service";
        let g = run(
            &[
                unit(proc(10, 1, "/usr/bin/hub", ""), service),
                unit(proc(9, 10, "/usr/libexec/web", ""), service),
            ],
            &menu,
        );
        assert_eq!((g.len(), g[0].app), (1, true), "{g:#?}");
    }

    #[test]
    fn a_steam_game_is_not_steam() {
        let menu = [
            entry("steam", "Steam", exe("/usr/bin/steam")),
            entry(
                "ARC Raiders",
                "ARC Raiders",
                Detection::Steam("1808500".into()),
            ),
        ];
        let start = "/s/reaper SteamLaunch AppId=1808500 -- /s/steamapps/common/Proton 9/proton run /s/steamapps/common/Arc Raiders/a.exe";
        let other = "/s/reaper SteamLaunch AppId=70 -- /s/steamapps/common/Half-Life/hl.sh";
        let in_steam = |p| unit(p, "app-steam@1.service");
        let g = run(
            &[
                in_steam(proc(10, 1, "/usr/bin/steam", "steam")),
                in_steam(proc(11, 10, "/s/reaper", start)),
                in_steam(proc(12, 11, "/s/wine64-preloader", r"Z:\s\steamapps\a.exe")),
                in_steam(proc(13, 10, "/s/reaper", other)),
            ],
            &menu,
        );
        assert_eq!(named(&g, "Steam").pids, [10]);
        assert_eq!(named(&g, "ARC Raiders").pids, [11, 12]);
        assert_eq!(
            named(&g, "Half-Life").rule,
            Some(Detection::Steam("70".into()))
        );
    }

    #[test]
    fn a_windows_game_under_wine_has_its_own_name() {
        let wine = "/opt/proton/wine64-preloader";
        let g = run(
            &[
                proc(10, 1, wine, r"Z:\games\My Game\Game.exe -windowed"),
                proc(11, 1, wine, r"C:\windows\system32\services.exe"),
            ],
            &[],
        );
        let game = named(&g, "Game");
        assert_eq!((game.app, &game.pids[..]), (true, &[10][..]));
        assert!(!named(&g, "wine64-preloader").app);
    }

    /// A menu entry that starts `bash -c …` must not collect every shell.
    #[test]
    fn interpreters_do_not_collect_other_programs() {
        let menu = [
            entry("tool", "Tool", exe("/usr/bin/bash")),
            entry("py", "Py", exe("/usr/bin/python3.14")),
        ];
        let g = run(
            &[
                proc(10, 1, "/usr/bin/bash", "bash"),
                proc(11, 1, "/usr/bin/python3.14", "python3 x.py"),
            ],
            &menu,
        );
        assert!(g.iter().all(|g| !g.app && g.rule.is_none()), "{g:#?}");
    }

    #[test]
    fn programs_started_in_a_terminal_are_their_own() {
        let menu = [
            entry("konsole", "Konsole", exe("/usr/bin/konsole")),
            entry("kate", "Kate", exe("/usr/bin/kate")),
        ];
        let g = run(
            &[
                proc(10, 1, "/usr/bin/konsole", ""),
                proc(11, 10, "/usr/bin/bash", "bash"),
                proc(12, 11, "/usr/bin/kate", "kate"),
                proc(13, 11, "/usr/bin/make", "make"),
            ],
            &menu,
        );
        assert_eq!(named(&g, "Konsole").pids, [10, 11, 13]);
        assert_eq!(named(&g, "Kate").pids, [12]);
    }

    #[test]
    fn services_are_in_the_background_and_kernel_threads_are_left_out() {
        let mut hidden = entry("notifier", "Notifier", exe("/usr/bin/notifier"));
        hidden.hidden = true;
        let mut root = proc(12, 1, "", "/usr/sbin/sshd -D");
        (root.own, root.name) = (false, "sshd".into());
        let mut kernel = proc(20, 2, "", "");
        (kernel.own, kernel.name) = (false, "kworker".into());
        let g = run(
            &[
                proc(10, 1, "/usr/bin/pipewire", "pipewire"),
                proc(11, 1, "/usr/bin/notifier", ""),
                root,
                kernel,
            ],
            &[hidden],
        );
        let names: Vec<&str> = g.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Notifier", "pipewire", "sshd"]);
        assert!(g.iter().all(|g| !g.app));
        assert_eq!(named(&g, "sshd").rule, None);
    }

    /// The sandbox around a watched Flatpak is not a second program.
    #[test]
    fn helpers_belong_to_the_watched_program() {
        let rule = Detection::Flatpak("org.example.App".into());
        let menu = [entry("org.example.App", "App", rule)];
        let mut programs = Vec::new();
        let new =
            serde_json::json!({ "name": "My app", "linux": { "flatpak": "org.example.App" } });
        crate::programs::add(&mut programs, &new).unwrap();
        let scope = "app-flatpak-org.example.App-1.scope";
        let list = [
            unit(proc(10, 1, "/usr/bin/bwrap", "bwrap"), scope),
            unit(proc(11, 10, "/app/bin/app", "app"), scope),
        ];
        let g = groups(&list, &HashMap::from([(11, 0)]), &programs, &menu);
        assert_eq!(g.len(), 1, "{g:#?}");
        assert_eq!(
            (g[0].id.as_str(), &g[0].pids[..]),
            ("my-app", &[10, 11][..])
        );
    }
}
