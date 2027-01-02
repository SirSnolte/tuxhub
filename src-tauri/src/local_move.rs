//! Moving an AppImage to another folder, for example on another drive, with
//! every start menu and autostart entry that starts it. The old file goes
//! last: until then every step can be taken back.
//!
//! Errors are codes the interface words: `not-movable`, `bad-folder`,
//! `same-folder`, `exists`, `no-exec`, `entry` and `io:<text>`.

use crate::local_apps::{self, LocalApp};
use crate::local_remove;
use crate::tools::{self, Programs};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

pub const NOT_MOVABLE: &str = "not-movable";
pub const BAD_FOLDER: &str = "bad-folder";
const SAME_FOLDER: &str = "same-folder";
const EXISTS: &str = "exists";
const NO_EXEC: &str = "no-exec";
const ENTRY: &str = "entry";

/// Names in a desktop entry where tuxhub moved its program to.
const MOVED_KEY: &str = "X-Tuxhub-Moved";

fn io(e: std::io::Error) -> String {
    format!("io:{e}")
}

/// Whether tuxhub moved the program of this desktop entry to `file`.
pub fn moved_to(entry: &Path, file: &Path) -> bool {
    std::fs::read_to_string(entry).is_ok_and(|text| {
        text.lines()
            .filter_map(|l| l.strip_prefix(MOVED_KEY)?.strip_prefix('='))
            .any(|v| Path::new(v) == file)
    })
}

/// Opens the properties of a game in Steam, which has "Move install folder".
pub async fn open_in_steam(programs: &Programs, game: &str) -> Result<(), String> {
    let id = local_remove::steam_app_id(game).ok_or(NOT_MOVABLE)?;
    let link = format!("steam://gameproperties/{id}");
    local_remove::run(&programs.xdg_open, &[&link]).await
}

/// The text of a desktop entry with `old`, the program it starts, replaced by
/// `new`; `None` when it does not start `old` or cannot be changed safely.
fn repointed(text: &str, old: &str, new: &str) -> Option<String> {
    let quote = |p: &str| format!("\"{p}\"");
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+,@:".contains(c);
    let written = if new.chars().all(plain) {
        new.to_string()
    } else {
        quote(new)
    };
    let mut in_entry = false;
    let mut changed = false;
    let mut out = Vec::new();
    for line in text.lines() {
        if line.trim_start().starts_with('[') {
            in_entry = line.trim() == "[Desktop Entry]";
        }
        // Actions of the entry start the same program.
        if let Some(exec) = line.strip_prefix("Exec=") {
            let before = local_apps::split_exec(exec);
            if before.first().map(String::as_str) == Some(old) {
                let quoted = quote(old);
                let from = if exec.contains(&quoted) { &quoted } else { old };
                let exec = exec.replacen(from, &written, 1);
                let after = local_apps::split_exec(&exec);
                if after.first().map(String::as_str) != Some(new) || after[1..] != before[1..] {
                    return None;
                }
                out.push(format!("Exec={exec}"));
                if in_entry {
                    changed = true;
                    out.push(format!("{MOVED_KEY}={new}"));
                }
                continue;
            }
        }
        if line.strip_prefix("TryExec=") == Some(old) {
            out.push(format!("TryExec={new}"));
        } else if !(in_entry && line.starts_with(&format!("{MOVED_KEY}="))) {
            out.push(line.to_string());
        }
    }
    changed.then(|| out.join("\n") + "\n")
}

/// Replaces a file at once: a crash leaves the old or the new text.
fn replace(path: &Path, text: &str) -> std::io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = path.with_file_name(format!(".{name}.tuxhub"));
    let write = || {
        let mut f = std::fs::File::create(&temp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::set_permissions(&temp, std::fs::metadata(path)?.permissions())?;
        std::fs::rename(&temp, path)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

/// Entries that start `old`, each with its old and new text.
fn entries(dirs: &[&Path], old: &str, new: &str) -> Vec<(PathBuf, String, String)> {
    let files = dirs
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|rd| rd.flatten().map(|e| e.path()));
    files
        .filter(|p| p.extension().is_some_and(|x| x == "desktop"))
        .filter_map(|p| {
            // A link is changed where it leads to.
            let p = p.canonicalize().ok()?;
            let before = std::fs::read_to_string(&p).ok()?;
            let after = repointed(&before, old, new)?;
            Some((p, before, after))
        })
        .collect()
}

/// Whether programs on the drive of `path` may run, by the mounts of
/// `/proc/self/mounts`.
fn runs_programs(mounts: &str, path: &Path) -> bool {
    let unescape = |s: &str| {
        s.replace("\\040", " ")
            .replace("\\011", "\t")
            .replace("\\134", "\\")
    };
    mounts
        .lines()
        .filter_map(|l| {
            let mut cols = l.split(' ').skip(1);
            Some((unescape(cols.next()?), cols.nth(1)?))
        })
        .filter(|(dir, _)| path.starts_with(dir))
        // The last of the deepest mounts is the one on top.
        .max_by_key(|(dir, _)| Path::new(dir).components().count())
        .is_none_or(|(_, options)| !options.split(',').any(|o| o == "noexec"))
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o100 != 0)
}

#[cfg(not(unix))]
fn executable(_: &Path) -> bool {
    true
}

/// Puts `file` at `target` too: a second name on the same drive, a copy on
/// another one. Never replaces a file.
fn place(file: &Path, target: &Path) -> Result<(), String> {
    let exists = |e: &std::io::Error| e.kind() == ErrorKind::AlreadyExists;
    match std::fs::hard_link(file, target) {
        Ok(()) => Ok(()),
        Err(e) if exists(&e) => Err(EXISTS.into()),
        Err(_) => copy(file, target),
    }
}

/// Copies `file` to the new file `target`, which can run afterwards.
fn copy(file: &Path, target: &Path) -> Result<(), String> {
    let exists = |e: &std::io::Error| e.kind() == ErrorKind::AlreadyExists;
    let mut from = std::fs::File::open(file).map_err(io)?;
    let mut to = match std::fs::File::create_new(target) {
        Ok(f) => f,
        Err(e) if exists(&e) => return Err(EXISTS.into()),
        Err(e) => return Err(io(e)),
    };
    let copied = std::io::copy(&mut from, &mut to)
        .and_then(|_| to.sync_all())
        .map_err(io);
    // Drives of Windows have no permissions to set; what counts is checked.
    if let Ok(meta) = from.metadata() {
        let _ = std::fs::set_permissions(target, meta.permissions());
    }
    let done = copied.and_then(|()| {
        executable(target)
            .then_some(())
            .ok_or_else(|| NO_EXEC.to_string())
    });
    done.inspect_err(|_| {
        let _ = std::fs::remove_file(target);
    })
}

/// Places the file, points its entries to it and removes the old one.
fn relocate(
    file: &Path,
    entry: &Path,
    old: &str,
    folder: &Path,
    autostart: &Path,
) -> Result<PathBuf, String> {
    let folder = folder.canonicalize().map_err(|_| BAD_FOLDER)?;
    // Characters with a meaning in desktop entries.
    let odd = |c: char| c.is_control() || "\"`$\\%".contains(c);
    let target = folder.join(file.file_name().ok_or(NOT_MOVABLE)?);
    let new = target.to_str().ok_or(BAD_FOLDER)?;
    if !folder.is_dir() || new.contains(odd) {
        return Err(BAD_FOLDER.into());
    }
    if file.parent() == Some(&folder) {
        return Err(SAME_FOLDER.into());
    }
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    if !runs_programs(&mounts, &folder) {
        return Err(NO_EXEC.into());
    }
    let menu = entry.parent().ok_or(ENTRY)?;
    let changes = entries(&[menu, autostart], old, new);
    if !changes.iter().any(|(p, ..)| p == entry) {
        return Err(ENTRY.into());
    }
    place(file, &target)?;
    for (i, (path, _, after)) in changes.iter().enumerate() {
        if let Err(e) = replace(path, after) {
            for (path, before, _) in &changes[..i] {
                let _ = replace(path, before);
            }
            let _ = std::fs::remove_file(&target);
            return Err(io(e));
        }
    }
    // The program starts from its new place already: a file that stays
    // behind only takes room.
    std::fs::remove_file(file).map_err(io)?;
    Ok(target)
}

/// Moves the AppImage `app` at `path` into `folder` and returns its new path.
/// A running one is quit first.
pub async fn move_appimage(
    app: &LocalApp,
    path: &str,
    folder: &Path,
    home: &Path,
    autostart: &Path,
) -> Result<PathBuf, String> {
    let link = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink());
    let files = local_remove::appimage_files(app, path, home).filter(|_| !link);
    let (file, entry) = files.ok_or(NOT_MOVABLE)?;
    if !folder.is_absolute() {
        return Err(BAD_FOLDER.into());
    }
    tools::quit(&file).await?;
    let (old, folder, autostart) = (path.to_string(), folder.to_owned(), autostart.to_owned());
    // Copying to another drive takes a while.
    tokio::task::spawn_blocking(move || relocate(&file, &entry, &old, &folder, &autostart))
        .await
        .map_err(|e| format!("io:{e}"))?
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::local_apps::LocalSource;
    use crate::tools::Fakes;
    use std::os::unix::fs::PermissionsExt;

    struct Setup {
        f: Fakes,
        home: PathBuf,
        file: PathBuf,
        entry: PathBuf,
        autostart: PathBuf,
        drive: PathBuf,
    }

    impl Setup {
        fn new(name: &str) -> Self {
            let f = Fakes::new(name);
            let root = f.dir.canonicalize().unwrap();
            let home = root.join("home");
            let menu = home.join("applications");
            let autostart = home.join("autostart");
            let drive = root.join("Big drive");
            for d in [&home.join("Apps"), &menu, &autostart, &drive] {
                std::fs::create_dir_all(d).unwrap();
            }
            let file = home.join("Apps/x.AppImage");
            std::fs::write(&file, "img").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            let entry = menu.join("x.desktop");
            let text = format!(
                "[Desktop Entry]\nType=Application\nName=X\nTryExec={0}\nExec=env A=1 {0} --flag %u\n\n[Desktop Action new]\nExec={0} --new\n",
                file.display()
            );
            std::fs::write(&entry, &text).unwrap();
            std::fs::write(menu.join("x-link.desktop"), &text).unwrap();
            std::fs::write(autostart.join("x.desktop"), &text).unwrap();
            Self {
                f,
                home,
                file,
                entry,
                autostart,
                drive,
            }
        }

        fn app(&self, path: &Path) -> LocalApp {
            LocalApp {
                desktop_id: "x.desktop".into(),
                name: "X".into(),
                summary: None,
                description: None,
                icon: None,
                homepage: None,
                repo: None,
                categories: vec![],
                source: LocalSource::Appimage {
                    path: path.to_string_lossy().into(),
                },
                command: vec![],
                autostart: false,
                system: false,
                desktop_file: self.entry.clone(),
            }
        }

        async fn go(&self, from: &Path, folder: &Path) -> Result<PathBuf, String> {
            let path = from.to_string_lossy();
            move_appimage(&self.app(from), &path, folder, &self.home, &self.autostart).await
        }
    }

    #[tokio::test]
    async fn every_entry_starts_the_moved_file() {
        let s = Setup::new("lm-move");
        let target = s.go(&s.file, &s.drive).await.unwrap();
        assert_eq!(target, s.drive.join("x.AppImage"));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "img");
        assert!(executable(&target) && !s.file.exists());
        for e in [
            s.entry.clone(),
            s.entry.with_file_name("x-link.desktop"),
            s.autostart.join("x.desktop"),
        ] {
            let text = std::fs::read_to_string(&e).unwrap();
            assert!(!text.contains(s.file.to_str().unwrap()), "{text}");
            let app = local_apps::parse_desktop(&text, "x.desktop", &e).unwrap();
            assert_eq!(app.exec, [target.to_str().unwrap(), "--flag"]);
            assert!(text.contains(&format!("Exec=env A=1 \"{}\" --flag %u", target.display())));
        }
    }

    #[tokio::test]
    async fn a_moved_program_can_be_moved_back_and_removed() {
        let s = Setup::new("lm-back");
        let target = s.go(&s.file, &s.drive).await.unwrap();
        // Outside the home folder, but tuxhub put it there.
        let files =
            |p: &Path| local_remove::appimage_files(&s.app(p), p.to_str().unwrap(), &s.home);
        assert!(files(&target).is_some());
        let other = s.drive.join("other.AppImage");
        std::fs::write(&other, "img").unwrap();
        assert!(files(&other).is_none());
        let back = s.go(&target, s.file.parent().unwrap()).await.unwrap();
        assert_eq!(back, s.file);
        assert!(!target.exists());
        let text = std::fs::read_to_string(&s.entry).unwrap();
        assert_eq!(text.matches(MOVED_KEY).count(), 1);
    }

    #[tokio::test]
    async fn refusing_changes_nothing() {
        let s = Setup::new("lm-refuse");
        let before = std::fs::read_to_string(&s.entry).unwrap();
        let taken = s.f.dir.join("taken");
        let odd = s.f.dir.join("100%");
        for d in [&taken, &odd] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(taken.join("x.AppImage"), "other").unwrap();
        let here = s.file.parent().unwrap();
        let cases: [(&Path, &str); 5] = [
            (&taken, EXISTS),
            (&odd, BAD_FOLDER),
            (here, SAME_FOLDER),
            (Path::new("relative"), BAD_FOLDER),
            (Path::new("/no/such/folder"), BAD_FOLDER),
        ];
        for (folder, why) in cases {
            assert_eq!(s.go(&s.file, folder).await.unwrap_err(), why, "{folder:?}");
        }
        assert_eq!(
            std::fs::read_to_string(taken.join("x.AppImage")).unwrap(),
            "other"
        );
        assert!(s.file.is_file());
        assert_eq!(std::fs::read_to_string(&s.entry).unwrap(), before);
        // An entry that starts something else is not repointed.
        std::fs::write(&s.entry, "[Desktop Entry]\nExec=/bin/other\n").unwrap();
        assert_eq!(s.go(&s.file, &s.drive).await.unwrap_err(), ENTRY);
        assert!(s.file.is_file() && !s.drive.join("x.AppImage").exists());
    }

    #[test]
    fn a_copy_keeps_running_and_replaces_nothing() {
        let s = Setup::new("lm-copy");
        let target = s.drive.join("x.AppImage");
        copy(&s.file, &target).unwrap();
        assert!(executable(&target) && s.file.is_file());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "img");
        assert_eq!(copy(&s.file, &target).unwrap_err(), EXISTS);
        // A copy that cannot run is taken back.
        std::fs::remove_file(&target).unwrap();
        std::fs::set_permissions(&s.file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(copy(&s.file, &target).unwrap_err(), NO_EXEC);
        assert!(!target.exists());
    }

    #[test]
    fn drives_without_programs_are_known_by_their_mount() {
        let mounts = "/dev/a / btrfs rw 0 0\n/dev/b /mnt/My\\040Disk ntfs3 rw,nosuid,noexec 0 0\n";
        assert!(runs_programs(mounts, Path::new("/home/u")));
        assert!(!runs_programs(mounts, Path::new("/mnt/My Disk/Apps")));
        assert!(runs_programs(mounts, Path::new("/mnt/My Disk 2")));
    }

    #[tokio::test]
    async fn steam_moves_its_games_itself() {
        let f = Fakes::new("lm-steam");
        f.set("xdg-open", "exit 0");
        open_in_steam(&f.programs, "620").await.unwrap();
        for bad in ["", "62a", "620;rm"] {
            assert!(open_in_steam(&f.programs, bad).await.is_err(), "{bad}");
        }
        assert_eq!(f.calls(), ["xdg-open steam://gameproperties/620"]);
    }
}
