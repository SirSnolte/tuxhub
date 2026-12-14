//! Systems is part of tuxhub. Started without a command, it opens the System
//! page of tuxhub instead of a window of its own.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// File next to the program in which tuxhub leaves the path of its own
/// program, for installations that are not in `PATH` (AppImage).
pub const HUB_EXE_FILE: &str = "hub-exe";

const HUB_EXE: &str = if cfg!(windows) {
    "tuxhub.exe"
} else {
    "tuxhub"
};

/// The tuxhub program: the one tuxhub left in [`HUB_EXE_FILE`], otherwise
/// the first `tuxhub` in `path`. Only absolute paths to existing files count.
pub fn find_hub(path: Option<&OsStr>, tool_root: Option<&Path>) -> Option<PathBuf> {
    let left = tool_root
        .and_then(|root| std::fs::read_to_string(root.join(HUB_EXE_FILE)).ok())
        .map(|text| PathBuf::from(text.trim()))
        .filter(|p| p.is_absolute() && p.is_file());
    left.or_else(|| {
        std::env::split_paths(path?)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(HUB_EXE))
            .find(|p| p.is_file())
    })
}

/// Starts tuxhub on its System page; a running tuxhub switches to it.
pub fn open_system_page() -> io::Result<()> {
    let hub = find_hub(
        std::env::var_os("PATH").as_deref(),
        crate::integration::tool_root().as_deref(),
    )
    .ok_or_else(|| {
        io::Error::other(
            "tuxhub was not found. Systems is part of tuxhub: open it on the System page there.",
        )
    })?;
    let mut cmd = Command::new(hub);
    cmd.args(["--page", "system"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = crate::platform::spawn_detached(&mut cmd)?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("systems-hub-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn finds_tuxhub_in_path() {
        let bin = dir("path");
        std::fs::write(bin.join(HUB_EXE), "").unwrap();
        let path = std::env::join_paths([Path::new("relative"), &bin]).unwrap();
        assert_eq!(find_hub(Some(&path), None), Some(bin.join(HUB_EXE)));
    }

    #[test]
    fn prefers_the_program_tuxhub_left() {
        let (root, bin, app) = (dir("root"), dir("bin"), dir("app"));
        std::fs::write(bin.join(HUB_EXE), "").unwrap();
        std::fs::write(app.join("tuxhub.AppImage"), "").unwrap();
        let left = app.join("tuxhub.AppImage");
        std::fs::write(root.join(HUB_EXE_FILE), format!("{}\n", left.display())).unwrap();
        let path = std::env::join_paths([&bin]).unwrap();
        assert_eq!(find_hub(Some(&path), Some(&root)), Some(left));
    }

    #[test]
    fn ignores_a_left_path_that_is_relative_or_gone() {
        let (root, bin) = (dir("stale"), dir("stale-bin"));
        std::fs::write(bin.join(HUB_EXE), "").unwrap();
        let path = std::env::join_paths([&bin]).unwrap();
        for left in ["tuxhub", "/nonexistent/tuxhub"] {
            std::fs::write(root.join(HUB_EXE_FILE), left).unwrap();
            assert_eq!(find_hub(Some(&path), Some(&root)), Some(bin.join(HUB_EXE)));
        }
    }

    #[test]
    fn finds_nothing_without_tuxhub() {
        let empty = dir("empty");
        let path = std::env::join_paths([&empty]).unwrap();
        assert_eq!(find_hub(Some(&path), Some(&empty)), None);
        assert_eq!(find_hub(None, None), None);
    }
}
