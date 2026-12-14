//! The logs of the system, to read and copy. Systems shows them as they are
//! and never changes them.

use crate::cleanup::run;
use crate::live::{Failure, on_field};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Interfaces take lines of at most 1 MiB, and JSON makes the text longer.
const MAX_TEXT: usize = 600 * 1024;
const MAX_LINES: u64 = 5000;
const SECONDS: u64 = 10;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Source {
    /// `journal:<name>`, `events:<name>` or `file:<path>`.
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// False for files only an administrator may read.
    pub readable: bool,
}

/// Logs a program of the system prints, with its arguments.
#[cfg(unix)]
const PRINTED: [(&str, &[&str]); 5] = [
    ("journal:errors", &["-b", "-p", "err"]),
    ("journal:boot", &["-b"]),
    ("journal:kernel", &["-k", "-b"]),
    ("journal:session", &["--user", "-b"]),
    ("journal:previous", &["-b", "-1"]),
];
#[cfg(windows)]
const PRINTED: [(&str, &[&str]); 3] = [
    ("events:System", &["qe", "System"]),
    ("events:Application", &["qe", "Application"]),
    ("events:Setup", &["qe", "Setup"]),
];

fn print(args: &[&str], lines: u64) -> Result<String, String> {
    if cfg!(windows) {
        // An event has about ten lines.
        let count = format!("/c:{}", (lines / 10).max(1));
        let args = [args, &["/rd:true", "/f:text", &count]].concat();
        return run("wevtutil", &args, SECONDS);
    }
    let count = lines.to_string();
    let common = ["--no-pager", "-q", "-o", "short-iso", "-n", &count];
    run("journalctl", &[args, &common].concat(), SECONDS)
}

/// Rotated, packed and binary files are left out.
fn is_current_text(name: &str) -> bool {
    let binary = ["btmp", "wtmp", "lastlog", "faillog", "README"];
    let ending = name.rsplit(['.', '-']).next().unwrap_or_default();
    let old = ending.bytes().all(|b| b.is_ascii_digit()) && ending != name;
    let packed = ["gz", "xz", "zst", "bz2", "old", "journal", "db"].contains(&ending);
    !old && !packed && !binary.iter().any(|b| name.starts_with(b))
}

/// Log files in a folder and the folders in it.
fn files(dir: &Path, depth: usize, out: &mut Vec<Source>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, name) = (e.path(), e.file_name());
        let Ok(m) = e.metadata() else { continue };
        if m.is_dir() && depth > 0 && name != "journal" {
            files(&path, depth - 1, out);
        } else if m.is_file() && m.len() > 0 && is_current_text(&name.to_string_lossy()) {
            out.push(Source {
                id: format!("file:{}", path.display()),
                size: Some(m.len()),
                readable: std::fs::File::open(&path).is_ok(),
                path: Some(path),
            });
        }
    }
}

pub fn list() -> Vec<Source> {
    let mut out: Vec<Source> = (PRINTED.iter())
        .map(|(id, _)| Source {
            id: id.to_string(),
            path: None,
            size: None,
            readable: true,
        })
        .collect();
    let mut found = Vec::new();
    if cfg!(unix) {
        files(Path::new("/var/log"), 1, &mut found);
    }
    found.sort_by_key(|s| (!s.readable, s.path.clone()));
    out.append(&mut found);
    out
}

/// The end of a text: at most `lines` lines and `max` bytes, whole lines.
fn tail(text: &str, lines: usize, max: usize) -> &str {
    let mut start = text.len().saturating_sub(max);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    if start > 0 {
        start += text[start..].find('\n').map_or(0, |i| i + 1);
    }
    let text = &text[start..];
    let end = text.trim_end_matches('\n');
    match end.rmatch_indices('\n').nth(lines.saturating_sub(1)) {
        Some((i, _)) => &end[i + 1..],
        None => end,
    }
}

fn read_end(path: &Path) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    // One byte more shows `tail` that the first line is not whole.
    f.seek(SeekFrom::Start(len.saturating_sub(MAX_TEXT as u64 + 1)))?;
    let mut bytes = Vec::new();
    f.take(MAX_TEXT as u64 + 1).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The name of one unit, without patterns.
fn is_unit(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._-:@\\".contains(&b);
    !name.is_empty() && name.len() < 256 && name.bytes().all(plain)
}

/// The last lines of a log: `{id, lines?}`, also `unit:<scope>:<name>`.
pub fn read(params: &Value) -> Result<Value, Failure> {
    let id = params["id"].as_str().unwrap_or_default();
    let lines = params["lines"].as_u64().unwrap_or(1000).clamp(1, MAX_LINES);
    let unit = id.strip_prefix("unit:").and_then(|u| u.split_once(':'));
    let text = if let Some((scope, unit)) = unit.filter(|u| cfg!(unix) && is_unit(u.1)) {
        let flag = if scope == "user" {
            "--user-unit"
        } else {
            "--unit"
        };
        print(&["-b", &format!("{flag}={unit}")], lines)?
    } else if let Some((_, args)) = PRINTED.iter().find(|p| p.0 == id) {
        print(args, lines)?
    } else {
        // Only files of the list, never any path a client sends.
        let source = list().into_iter().find(|s| s.id == id);
        let path = source.and_then(|s| s.path);
        let path = path.ok_or_else(|| on_field("id", "unknown log"))?;
        read_end(&path).map_err(|e| e.to_string())?
    };
    let shown = if cfg!(windows) {
        // The newest event comes first.
        let end = (0..=text.len().min(MAX_TEXT)).rev();
        let end = end.into_iter().find(|i| text.is_char_boundary(*i));
        &text[..end.unwrap_or(0)]
    } else {
        tail(&text, lines as usize, MAX_TEXT)
    };
    Ok(json!({ "text": shown }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_of_a_log_has_whole_lines() {
        assert_eq!(tail("a\nb\nc\n", 2, 100), "b\nc");
        assert_eq!(tail("a\nb", 9, 100), "a\nb");
        assert_eq!(tail("long line\nb\n", 9, 5), "b");
        assert_eq!(tail("", 5, 100), "");
        assert_eq!(tail("ää\nö", 9, 4), "ö");
    }

    #[test]
    fn only_current_text_logs_are_listed() {
        for name in ["dnf5.log", "messages", "boot.log", "firewalld"] {
            assert!(is_current_text(name), "{name}");
        }
        for name in [
            "dnf5.log.1",
            "boot.log-20261129",
            "syslog.2.gz",
            "btmp",
            "wtmp.db",
        ] {
            assert!(!is_current_text(name), "{name}");
        }
    }

    #[test]
    fn other_files_are_not_read() {
        for id in [
            "file:/etc/passwd",
            "file:/var/log/../../etc/passwd",
            "",
            "journal:x",
            "unit:user:*",
        ] {
            assert!(read(&json!({ "id": id })).is_err(), "{id}");
        }
    }
}
