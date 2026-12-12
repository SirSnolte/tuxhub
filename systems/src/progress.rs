//! What a long job is doing right now: a share and a short activity, read
//! from the lines other programs print (Flatpak, PackageKit, DNF).

use serde::Serialize;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// One step of a job. `key` names the text of the interface.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Activity {
    /// Done part of the step, 0 to 1, when the program says it.
    pub share: Option<f64>,
    /// `prepare`, `download`, `install`, `update`, `remove`, `clean`, `work`.
    pub key: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub of: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Activity {
    pub fn new(key: &'static str) -> Self {
        Self {
            key,
            ..Self::default()
        }
    }

    fn counted(key: &'static str, n: u64, of: u64, name: Option<&str>) -> Self {
        let name = name.map(str::trim).filter(|x| !x.is_empty());
        Self {
            share: (of > 0).then(|| (n.saturating_sub(1) as f64 / of as f64).min(1.0)),
            key,
            n: Some(n),
            of: Some(of),
            name: name.map(|x| x.chars().take(80).collect()),
        }
    }
}

/// `Updating 2/5…` or `Installing 1/3… org.gnome.Platform` of Flatpak.
pub fn flatpak(line: &str) -> Option<Activity> {
    let line = line.trim();
    let (word, rest) = line.split_once(' ')?;
    let key = match word {
        "Updating" => "update",
        "Installing" => "install",
        "Uninstalling" => "remove",
        _ => return None,
    };
    let (count, name) = rest
        .split_once('…')
        .or_else(|| rest.split_once("..."))
        .unwrap_or((rest, ""));
    let (n, of) = count.trim().split_once('/')?;
    Some(Activity::counted(
        key,
        n.parse().ok()?,
        of.parse().ok()?,
        Some(name),
    ))
}

/// PackageKit (`pkcon -p`): `Status:\tDownloading packages` sets what
/// happens, `Percentage:\t42` how far.
pub fn pkcon(line: &str, now: &mut Activity) -> bool {
    let line = line.trim();
    if let Some(p) = line.strip_prefix("Percentage:") {
        let Ok(p) = p.trim().parse::<f64>() else {
            return false;
        };
        // PackageKit says 101 when it does not know.
        now.share = (0.0..=100.0).contains(&p).then_some(p / 100.0);
        return true;
    }
    let Some(status) = line.strip_prefix("Status:") else {
        return false;
    };
    let s = status.trim().to_lowercase();
    now.key = if s.contains("download") {
        "download"
    } else if s.contains("install") || s.contains("updat") {
        "install"
    } else if s.contains("finish") || s.contains("success") {
        return false;
    } else {
        "prepare"
    };
    now.share = None;
    true
}

/// DNF 5: `[ 3/120] firefox-146.0-1.fc45.x86_64 100% | 2.0 MiB/s | …`.
pub fn dnf(line: &str, key: &'static str) -> Option<Activity> {
    let rest = line.trim().strip_prefix('[')?;
    let (count, rest) = rest.split_once(']')?;
    let (n, of) = count.trim().split_once('/')?;
    let name = rest.split_whitespace().next();
    Some(Activity::counted(
        key,
        n.trim().parse().ok()?,
        of.trim().parse().ok()?,
        name,
    ))
}

/// Runs a program and hands every line of its output, also the parts that
/// end in `\r`, to `line` as it arrives. Returns the standard output and
/// whether it succeeded; `None` after `seconds`.
pub fn run_lines(
    cmd: &mut Command,
    input: &[u8],
    seconds: u64,
    mut line: impl FnMut(&str),
) -> std::io::Result<(bool, Option<i32>, String)> {
    let mut child = cmd
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("piped");
    let input = input.to_vec();
    // Writing in a thread: the program may print before it read everything.
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let (tx, rx) = mpsc::channel::<(bool, String)>();
    let readers: Vec<_> = [
        (
            true,
            Box::new(child.stdout.take().expect("piped")) as Box<dyn Read + Send>,
        ),
        (false, Box::new(child.stderr.take().expect("piped"))),
    ]
    .into_iter()
    .map(|(out, pipe)| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(pipe);
            let mut buf = Vec::new();
            // Progress bars rewrite their line with `\r`.
            while let Ok(n) = r.read_until(b'\n', &mut buf) {
                if n == 0 {
                    break;
                }
                for part in buf.split(|b| *b == b'\r' || *b == b'\n') {
                    if !part.is_empty() {
                        let _ = tx.send((out, String::from_utf8_lossy(part).into_owned()));
                    }
                }
                buf.clear();
            }
        })
    })
    .collect();
    drop(tx);
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut stdout = String::new();
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok((out, text)) => {
                if out {
                    stdout.push_str(&text);
                    stdout.push('\n');
                }
                line(&text);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < end => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::ErrorKind::TimedOut.into());
            }
        }
    }
    for r in readers {
        let _ = r.join();
    }
    let _ = writer.join();
    let status = child.wait()?;
    Ok((status.success(), status.code(), stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_of_the_package_tools_are_read() {
        let a = flatpak("Updating 2/5… org.gnome.Platform").unwrap();
        assert_eq!(
            (a.key, a.n, a.of, a.share),
            ("update", Some(2), Some(5), Some(0.2))
        );
        assert_eq!(a.name.as_deref(), Some("org.gnome.Platform"));
        assert_eq!(flatpak("Installing 1/1…").unwrap().name, None);
        assert_eq!(flatpak("Looking for updates…"), None);
        assert_eq!(flatpak("Updating a/b…"), None);

        let mut now = Activity::new("prepare");
        assert!(pkcon("Status:\tDownloading packages", &mut now));
        assert!(pkcon("Percentage:\t42", &mut now));
        assert_eq!((now.key, now.share), ("download", Some(0.42)));
        assert!(pkcon("Percentage:\t101", &mut now));
        assert_eq!(now.share, None);
        assert!(!pkcon("Results:", &mut now));

        let d = dnf(
            "[ 3/120] firefox-146.0-1.fc45.x86_64 100% |   2.0 MiB/s | 300 KiB",
            "download",
        )
        .unwrap();
        assert_eq!(
            (d.n, d.of, d.name.as_deref()),
            (Some(3), Some(120), Some("firefox-146.0-1.fc45.x86_64"))
        );
        assert_eq!(dnf("Total size: 3 GiB", "download"), None);
    }

    #[cfg(unix)]
    #[test]
    fn lines_arrive_while_the_program_runs() {
        let mut seen = Vec::new();
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "printf 'a\\rb\\n'; echo err >&2; read x; echo \"got $x\"; exit 3",
        ]);
        let (ok, code, out) =
            run_lines(&mut cmd, b"in\n", 10, |l| seen.push(l.to_string())).unwrap();
        assert!(!ok && code == Some(3));
        assert_eq!(out, "a\nb\ngot in\n");
        seen.sort();
        assert_eq!(seen, ["a", "b", "err", "got in"]);
        let mut slow = Command::new("sleep");
        slow.arg("5");
        let e = run_lines(&mut slow, b"", 1, |_| {}).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
    }
}
