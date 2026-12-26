//! Programs that can be added: installed apps, services, running processes
//! and dropped files; their icons.
//!
//! Linux reads the desktop entries of the menu and asks systemd for the
//! running services. Windows reads the installed programs from the
//! registry and the targets of dropped shortcuts (`.lnk`).

use crate::programs::Detection;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// A program to choose in "Add program".
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Candidate {
    pub name: String,
    /// `app`, `service`, `process` or `file`.
    pub source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Rule for the running system.
    pub detection: Detection,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    /// What tells it apart: path, Flatpak id, service name.
    pub detail: String,
}

const MAX_ICON_BYTES: u64 = 512 * 1024;

// ------------------------------------------------------- Desktop entries

/// The fields of a desktop entry that matter here.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct DesktopEntry {
    pub name: String,
    pub exec: Vec<String>,
    pub icon: Option<String>,
    pub hidden: bool,
    pub flatpak: Option<String>,
}

/// Splits an `Exec` value into arguments: quotes and escapes as in the
/// desktop entry specification; field codes (`%f`, `%U` …) are dropped.
pub(crate) fn split_exec(exec: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = exec.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            '\\' if quoted => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            ' ' | '\t' if !quoted => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            _ => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out.into_iter()
        .filter(|a| !(a.len() == 2 && a.starts_with('%')))
        .collect()
}

pub(crate) fn parse_desktop(text: &str, lang: &str) -> Option<DesktopEntry> {
    let mut e = DesktopEntry::default();
    let mut in_main = false;
    let mut is_app = false;
    let mut localized = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "Type" => is_app = v == "Application",
            "Name" => e.name = v.to_string(),
            _ if k == format!("Name[{lang}]") => localized = Some(v.to_string()),
            "Exec" => e.exec = split_exec(v),
            "Icon" => e.icon = Some(v.to_string()).filter(|i| !i.is_empty()),
            "NoDisplay" | "Hidden" => e.hidden |= v == "true",
            "X-Flatpak" => e.flatpak = Some(v.to_string()),
            _ => {}
        }
    }
    if let Some(l) = localized {
        e.name = l;
    }
    (is_app && !e.name.is_empty() && !e.exec.is_empty()).then_some(e)
}

/// Whether a file is a compiled program (ELF), not a script.
fn is_binary(path: &Path) -> bool {
    let mut head = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head))
        .is_ok()
        && &head == b"\x7fELF"
}

pub(crate) fn find_in_path(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|d| d.join(program))
            .find(|p| p.is_file())
    })
}

/// The rule for the program a command starts: the Flatpak, the program
/// file for compiled programs, otherwise its name (scripts run under an
/// interpreter, so their path is not the process's program).
pub(crate) fn detection_for_command(args: &[String], flatpak: Option<&str>) -> Option<Detection> {
    // The menu entry of a Steam game starts Steam with a link to the game.
    let game = args
        .iter()
        .find_map(|a| a.strip_prefix("steam://rungameid/"))
        .map(|id| Detection::Steam(id.to_string()))
        .filter(|d| d.validate().is_ok());
    if game.is_some() {
        return game;
    }
    if let Some(id) = flatpak {
        return Some(Detection::Flatpak(id.to_string()));
    }
    let mut args = args.iter().map(String::as_str).peekable();
    let mut program = args.next()?;
    if Path::new(program).file_name().is_some_and(|n| n == "env") {
        program = args.find(|a| !a.contains('=') && !a.starts_with('-'))?;
    }
    if Path::new(program)
        .file_name()
        .is_some_and(|n| n == "flatpak")
    {
        let mut rest = args.skip_while(|a| *a != "run");
        rest.next()?;
        let id = rest.find(|a| !a.starts_with('-'))?;
        return Some(Detection::Flatpak(id.to_string()));
    }
    let path = if program.starts_with('/') {
        Some(PathBuf::from(program))
    } else {
        find_in_path(program)
    };
    match path {
        Some(p) if is_binary(&p) => {
            let p = std::fs::canonicalize(&p).unwrap_or(p);
            Some(Detection::Exe(p.to_string_lossy().into_owned()))
        }
        _ => Some(Detection::ExeName(
            Path::new(program).file_name()?.to_str()?.to_string(),
        )),
    }
}

/// Whether a command names a program that exists.
pub fn is_program(command: &str) -> bool {
    let path = Path::new(command);
    if path.is_absolute() {
        path.is_file()
    } else {
        cfg!(windows) || find_in_path(command).is_some()
    }
}

fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(home) = crate::paths::data_home() {
        dirs.push(home.clone());
        dirs.push(home.join("flatpak/exports/share"));
    }
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(
        system
            .split(':')
            .map(PathBuf::from)
            .filter(|p| p.is_absolute()),
    );
    dirs.push(PathBuf::from("/var/lib/flatpak/exports/share"));
    dirs.dedup();
    dirs
}

/// The desktop entries of the menu: `(id, path)`, the user's first.
pub fn desktop_files() -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for dir in data_dirs() {
        let Ok(entries) = std::fs::read_dir(dir.join("applications")) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            // A line break in the name would become a line of a menu entry.
            if name.contains(char::is_control) {
                continue;
            }
            if let Some(id) = name.strip_suffix(".desktop")
                && !out.iter().any(|(i, _)| i == id)
                // Copies that start through Systems are not the original.
                && !is_redirected(&path)
            {
                out.push((id.to_string(), path));
            }
        }
    }
    out
}

#[cfg(unix)]
fn is_redirected(path: &Path) -> bool {
    crate::redirect::is_copy(path)
}

#[cfg(windows)]
fn is_redirected(_path: &Path) -> bool {
    false
}

fn lang() -> &'static str {
    crate::platform::desktop_locale()
}

/// The rule of a desktop entry id; `None` when it is not installed.
pub fn resolve_desktop(id: &str) -> Option<Detection> {
    let (_, path) = desktop_files().into_iter().find(|(i, _)| i == id)?;
    let e = parse_desktop(&std::fs::read_to_string(path).ok()?, lang())?;
    detection_for_command(&e.exec, e.flatpak.as_deref())
}

/// An entry of the menu with the rule for the program it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuApp {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    /// Not shown in the menu: helpers and services.
    pub hidden: bool,
    pub rule: Detection,
    pub command: Vec<String>,
}

/// All entries of the menu, to name running programs.
#[cfg(unix)]
pub fn menu() -> Vec<MenuApp> {
    let entry = |(id, path): (String, PathBuf)| {
        let e = parse_desktop(&std::fs::read_to_string(path).ok()?, lang())?;
        Some(MenuApp {
            rule: detection_for_command(&e.exec, e.flatpak.as_deref())?,
            id,
            name: e.name,
            icon: e.icon,
            hidden: e.hidden,
            command: e.exec,
        })
    };
    desktop_files().into_iter().filter_map(entry).collect()
}

#[cfg(windows)]
pub fn menu() -> Vec<MenuApp> {
    let entry = |c: Candidate| MenuApp {
        id: c.detail,
        name: c.name,
        icon: c.icon,
        hidden: false,
        rule: c.detection,
        command: c.command,
    };
    installed().into_iter().map(entry).collect()
}

/// Installed apps of the menu.
#[cfg(unix)]
pub fn installed() -> Vec<Candidate> {
    let lang = lang();
    let mut out: Vec<Candidate> = Vec::new();
    for (id, path) in desktop_files() {
        let Some(e) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| parse_desktop(&t, lang))
        else {
            continue;
        };
        if e.hidden {
            continue;
        }
        let Some(detection) = detection_for_command(&e.exec, e.flatpak.as_deref()) else {
            continue;
        };
        let detail = match &detection {
            Detection::Flatpak(f) => f.clone(),
            _ => id.clone(),
        };
        out.push(Candidate {
            name: e.name,
            source: "app",
            icon: e.icon,
            detection: Detection::Desktop(id),
            command: e.exec,
            detail,
        });
    }
    out.sort_by_key(|c| c.name.to_lowercase());
    out
}

/// Installed programs from the uninstall entries of the registry.
#[cfg(windows)]
pub fn installed() -> Vec<Candidate> {
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
    let mut out: Vec<Candidate> = Vec::new();
    let roots = [
        (windows_registry::LOCAL_MACHINE, KEY.to_string()),
        (
            windows_registry::LOCAL_MACHINE,
            KEY.replace("Software\\", "Software\\WOW6432Node\\"),
        ),
        (windows_registry::CURRENT_USER, KEY.to_string()),
    ];
    for (root, path) in roots {
        let Ok(list) = root.open(&path) else { continue };
        for name in list.keys().into_iter().flatten() {
            let Ok(k) = list.open(&name) else { continue };
            if k.get_u32("SystemComponent").unwrap_or(0) == 1 {
                continue;
            }
            let Ok(display) = k.get_string("DisplayName") else {
                continue;
            };
            // "C:\Program Files\App\app.exe,0" → the program file.
            let icon = k.get_string("DisplayIcon").unwrap_or_default();
            let exe = icon
                .split(',')
                .next()
                .unwrap_or_default()
                .trim_matches('"')
                .to_string();
            if !exe.to_ascii_lowercase().ends_with(".exe")
                || exe.to_ascii_lowercase().contains("unins")
                || out.iter().any(|c| c.detail == exe)
            {
                continue;
            }
            out.push(Candidate {
                name: display,
                source: "app",
                icon: None,
                detection: Detection::Exe(exe.clone()),
                command: vec![exe.clone()],
                detail: exe,
            });
        }
    }
    out.sort_by_key(|c| c.name.to_lowercase());
    out
}

/// Running services: systemd services of the system and of the user.
#[cfg(unix)]
pub fn services() -> Vec<Candidate> {
    let mut out = Vec::new();
    for scope in ["--system", "--user"] {
        let Ok(o) = std::process::Command::new("systemctl")
            .args([
                scope,
                "show",
                "--type=service",
                "--state=running",
                "--property=Id,Description,MainPID",
                "*",
            ])
            .stderr(std::process::Stdio::null())
            .output()
        else {
            continue;
        };
        for block in String::from_utf8_lossy(&o.stdout).split("\n\n") {
            let get = |k: &str| {
                block
                    .lines()
                    .find_map(|l| l.strip_prefix(k)?.strip_prefix('='))
                    .map(str::to_string)
            };
            let (Some(id), Some(pid)) = (get("Id"), get("MainPID")) else {
                continue;
            };
            let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) else {
                continue;
            };
            let comm = comm.trim().to_string();
            if comm.is_empty() || pid == "0" {
                continue;
            }
            out.push(Candidate {
                name: get("Description")
                    .filter(|d| !d.is_empty())
                    .unwrap_or_else(|| id.clone()),
                source: "service",
                icon: None,
                detection: Detection::Name {
                    name: comm,
                    args: None,
                },
                command: Vec::new(),
                detail: id,
            });
        }
    }
    out
}

#[cfg(windows)]
pub fn services() -> Vec<Candidate> {
    Vec::new()
}

// ------------------------------------------------------------- Dropped files

/// The target of a Windows shortcut (`.lnk`): the local base path of its
/// link info.
pub(crate) fn lnk_target(data: &[u8]) -> Option<String> {
    let u16_at = |o: usize| Some(u16::from_le_bytes(data.get(o..o + 2)?.try_into().ok()?) as usize);
    let u32_at = |o: usize| Some(u32::from_le_bytes(data.get(o..o + 4)?.try_into().ok()?) as usize);
    if u32_at(0)? != 0x4C {
        return None;
    }
    let flags = u32_at(0x14)?;
    let mut pos = 0x4C;
    if flags & 1 != 0 {
        pos += 2 + u16_at(pos)?;
    }
    if flags & 2 == 0 {
        return None;
    }
    let info = pos;
    let base = u32_at(info + 16)?;
    let start = info + base;
    let end = start + data.get(start..)?.iter().position(|b| *b == 0)?;
    let path = String::from_utf8_lossy(&data[start..end]).into_owned();
    (!path.is_empty()).then_some(path)
}

/// A program from a dropped file: a desktop entry, a Windows shortcut, or a
/// program file. Errors are codes: `files.not-a-file`, `files.not-a-program`.
pub fn from_file(path: &Path) -> Result<Candidate, &'static str> {
    let meta = std::fs::metadata(path).map_err(|_| "files.not-a-file")?;
    if !path.is_absolute() || !meta.is_file() {
        return Err("files.not-a-file");
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Program")
        .to_string();
    let detail = path.to_string_lossy().into_owned();
    if ext == "desktop" {
        let text = std::fs::read_to_string(path).map_err(|_| "files.not-a-program")?;
        let e = parse_desktop(&text, lang()).ok_or("files.not-a-program")?;
        let detection =
            detection_for_command(&e.exec, e.flatpak.as_deref()).ok_or("files.not-a-program")?;
        return Ok(Candidate {
            name: e.name,
            source: "file",
            icon: e.icon,
            detection,
            command: e.exec,
            detail,
        });
    }
    if ext == "lnk" {
        if meta.len() > 1024 * 1024 {
            return Err("files.not-a-program");
        }
        let data = std::fs::read(path).map_err(|_| "files.not-a-program")?;
        let target = lnk_target(&data).ok_or("files.not-a-program")?;
        if target.to_ascii_lowercase().ends_with("tuxhub-systems.exe") {
            return Err("files.not-a-program");
        }
        return Ok(Candidate {
            name: stem,
            source: "file",
            icon: None,
            detection: Detection::Exe(target.clone()),
            command: vec![target],
            detail,
        });
    }
    let executable = ext == "exe" || {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode() & 0o111 != 0 && is_binary(path)
        }
        #[cfg(windows)]
        {
            false
        }
    };
    if !executable {
        return Err("files.not-a-program");
    }
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let canonical = canonical
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();
    Ok(Candidate {
        name: stem,
        source: "file",
        icon: None,
        detection: Detection::Exe(canonical.clone()),
        command: vec![canonical],
        detail,
    })
}

// ------------------------------------------------------------------ Icons

/// Image file of an icon: an absolute path, or a name of the icon theme.
fn icon_file(icon: &str) -> Option<PathBuf> {
    let direct = Path::new(icon);
    if direct.is_absolute() {
        return direct.is_file().then(|| direct.to_path_buf());
    }
    if icon.contains(['/', '\\']) || icon.contains("..") {
        return None;
    }
    let sizes = [
        "scalable", "256x256", "128x128", "96x96", "64x64", "48x48", "32x32",
    ];
    for dir in data_dirs() {
        for size in sizes {
            for ext in ["svg", "png"] {
                let p = dir.join(format!("icons/hicolor/{size}/apps/{icon}.{ext}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        for ext in ["svg", "png"] {
            let p = dir.join(format!("pixmaps/{icon}.{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// The icon as `data:` URL for the interface, which loads no local files.
pub fn icon_data_url(icon: &str) -> Option<String> {
    let path = icon_file(icon)?;
    let mime = match path.extension()?.to_str()? {
        "svg" => "image/svg+xml",
        "png" => "image/png",
        _ => return None,
    };
    if std::fs::metadata(&path).ok()?.len() > MAX_ICON_BYTES {
        return None;
    }
    let data = std::fs::read(&path).ok()?;
    Some(format!("data:{mime};base64,{}", base64(&data)))
}

pub(crate) fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Whether the program of a rule is still installed (edge case 4).
pub fn installed_target(d: &Detection) -> bool {
    match d {
        Detection::Exe(p) => Path::new(p).exists(),
        Detection::Flatpak(id) => {
            let user = crate::paths::data_home().map(|h| h.join("flatpak/app").join(id));
            Path::new("/var/lib/flatpak/app").join(id).exists() || user.is_ok_and(|u| u.exists())
        }
        Detection::Desktop(id) => resolve_desktop(id).is_some(),
        Detection::ExeName(_) | Detection::Name { .. } | Detection::Steam(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_lines_are_split_like_the_specification() {
        assert_eq!(split_exec("/usr/bin/steam %U"), ["/usr/bin/steam"]);
        assert_eq!(
            split_exec(r#""/opt/My App/run" --flag "a \"b\"" %f"#),
            ["/opt/My App/run", "--flag", "a \"b\""]
        );
        assert_eq!(split_exec("  a   b "), ["a", "b"]);
    }

    /// The menu entry of a Steam game starts `steam`, but is not Steam.
    #[test]
    fn menu_entries_of_steam_games_mean_the_game() {
        let rule = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            detection_for_command(&args, None)
        };
        let game = Some(Detection::Steam("1808500".into()));
        assert_eq!(rule(&["steam", "steam://rungameid/1808500"]), game);
        assert_eq!(
            rule(&[
                "flatpak",
                "run",
                "com.valvesoftware.Steam",
                "steam://rungameid/1808500"
            ]),
            game
        );
        assert_ne!(rule(&["steam", "steam://open/games"]), game);
        assert!(!matches!(
            rule(&["steam", "steam://rungameid/"]),
            Some(Detection::Steam(_))
        ));
    }

    #[test]
    fn desktop_entries_give_name_command_and_flatpak() {
        let text = "[Desktop Entry]\nType=Application\nName=Discord\nName[de]=Discord DE\n\
            Exec=/usr/bin/flatpak run --branch=stable --command=discord com.discordapp.Discord %U\n\
            Icon=com.discordapp.Discord\nX-Flatpak=com.discordapp.Discord\n\
            [Desktop Action new]\nName=Other\nExec=nope\n";
        let e = parse_desktop(text, "de").unwrap();
        assert_eq!(e.name, "Discord DE");
        assert_eq!(e.icon.as_deref(), Some("com.discordapp.Discord"));
        assert_eq!(
            detection_for_command(&e.exec, None),
            Some(Detection::Flatpak("com.discordapp.Discord".into()))
        );
        assert_eq!(
            parse_desktop("[Desktop Entry]\nType=Link\nName=x\nExec=y", "en"),
            None
        );
        assert_eq!(
            detection_for_command(&["env".into(), "A=1".into(), "my-script".into()], None),
            Some(Detection::ExeName("my-script".into()))
        );
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn shortcuts_point_to_their_program() {
        // Header (0x4C bytes, flag HasLinkInfo), then a link info whose local
        // base path follows its 28-byte header.
        let mut lnk = vec![0u8; 0x4C];
        lnk[0] = 0x4C;
        lnk[0x14] = 2;
        let path = b"C:\\Games\\game.exe\0";
        let mut info = vec![0u8; 28];
        info[16] = 28;
        info.extend_from_slice(path);
        lnk.extend(info);
        assert_eq!(lnk_target(&lnk).as_deref(), Some("C:\\Games\\game.exe"));
        assert_eq!(lnk_target(&[0u8; 10]), None);
    }

    /// Edge case 7 for programs: folders and other files are refused.
    #[test]
    fn dropped_files_that_are_no_programs_are_refused() {
        let dir = std::env::temp_dir().join(format!("tuxhub-systems-apps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let text = dir.join("notes.txt");
        std::fs::write(&text, "x").unwrap();
        assert_eq!(from_file(&dir), Err("files.not-a-file"));
        assert_eq!(from_file(&text), Err("files.not-a-program"));
        let me = std::env::current_exe().unwrap();
        if cfg!(unix) {
            let c = from_file(&me).unwrap();
            assert_eq!(
                c.detection,
                Detection::Exe(std::fs::canonicalize(&me).unwrap().to_string_lossy().into())
            );
        }
    }
}
