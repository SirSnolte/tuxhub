//! Lets programs start through Systems: a copy of their menu entry in the
//! user's folder hides the original and starts
//! `tuxhub-systems launch <program> -- <original command>`. Only files with
//! the marker are ever changed or removed.

use std::io;
use std::path::{Path, PathBuf};

pub const MARKER: &str = "X-Tuxhub-Systems-Original=";

/// Whether a menu entry is one of these copies.
pub fn is_copy(path: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|t| t.lines().any(|l| l.starts_with(MARKER)))
}

/// The copy of a menu entry: every command goes through Systems.
fn rewrite(text: &str, original: &Path, exe: &str, program: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        if let Some(cmd) = line.strip_prefix("Exec=") {
            out += &format!("Exec={exe} launch {program} -- {cmd}\n");
        } else if line.starts_with("DBusActivatable") {
            // Would bypass the command.
        } else {
            out += &format!("{line}\n");
            if line.trim() == "[Desktop Entry]"
                && !original.to_string_lossy().contains(char::is_control)
            {
                out += &format!("{MARKER}{}\n", original.display());
            }
        }
    }
    out
}

/// Creates, renews and removes the copies. `wanted`: program id and menu
/// entry. Returns the programs whose entry cannot be redirected (edge case
/// 11: none, or the user has an own copy).
pub fn sync(wanted: &[(String, Option<String>)], exe: &Path) -> io::Result<Vec<String>> {
    let dir = crate::paths::data_home()?.join("applications");
    let exe = crate::integration::desktop_quote(exe);
    let mut failed = Vec::new();
    let mut keep = Vec::new();
    let originals = if wanted.is_empty() {
        Vec::new()
    } else {
        crate::collect::apps::desktop_files()
    };
    for (program, entry) in wanted {
        let original = entry
            .as_ref()
            .and_then(|e| originals.iter().find(|(id, _)| id == e));
        let copy = entry.as_ref().map(|e| dir.join(format!("{e}.desktop")));
        let (Some((_, original)), Some(copy)) = (original, copy) else {
            failed.push(program.clone());
            continue;
        };
        if *original == copy {
            failed.push(program.clone());
            continue;
        }
        let text = rewrite(&std::fs::read_to_string(original)?, original, &exe, program);
        if std::fs::read_to_string(&copy).ok().as_deref() != Some(&text) {
            crate::config::write_atomic(&copy, text.as_bytes())?;
        }
        keep.push(copy);
    }
    for old in copies(&dir) {
        if !keep.contains(&old) {
            std::fs::remove_file(old)?;
        }
    }
    Ok(failed)
}

fn copies(dir: &Path) -> Vec<PathBuf> {
    let files = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path());
    files
        .filter(|p| p.extension().is_some_and(|e| e == "desktop") && is_copy(p))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_of_the_entry_goes_through_systems() {
        let t = "[Desktop Entry]\nName=A\nExec=\"/opt/a b\" %U\nDBusActivatable=true\n[Desktop Action n]\nExec=a --new\n";
        let out = rewrite(
            t,
            Path::new("/usr/share/applications/a.desktop"),
            "\"/x/ts\"",
            "a",
        );
        assert_eq!(
            out,
            "[Desktop Entry]\nX-Tuxhub-Systems-Original=/usr/share/applications/a.desktop\nName=A\nExec=\"/x/ts\" launch a -- \"/opt/a b\" %U\n[Desktop Action n]\nExec=\"/x/ts\" launch a -- a --new\n"
        );
    }
}
