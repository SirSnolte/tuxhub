//! `tuxhub-systems launch <program> -- <command…>`: lets the service run the
//! actions before the start and set the limits, then becomes the program. A
//! service that does not answer never holds a program back for more than
//! two seconds.

use crate::client;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io;
use std::time::{Duration, Instant};

const NO_ANSWER: Duration = Duration::from_secs(2);

/// Asks the service; `None` when it does not answer in time.
fn ask(program: &str) -> Option<Value> {
    let (tx, rx) = std::sync::mpsc::channel();
    let program = program.to_string();
    std::thread::spawn(move || {
        let Ok(stream) = client::connect() else {
            return;
        };
        let mut last = client::request_on(
            &stream,
            "systems.launch.prepare",
            json!({ "id": program, "pid": std::process::id() }),
        );
        while let Ok(v) = last {
            let waiting = v["state"] == "waiting";
            let token = v["token"].clone();
            if tx.send(v).is_err() || !waiting {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
            last = client::request_on(&stream, "systems.launch.status", json!({ "token": token }));
        }
    });
    let mut heard = Instant::now();
    loop {
        match rx.recv_timeout(NO_ANSWER.saturating_sub(heard.elapsed())) {
            Ok(v) if v["state"] != "waiting" => return Some(v),
            Ok(_) => heard = Instant::now(),
            Err(_) => return None,
        }
    }
}

pub fn run(program: &str, command: &[OsString]) -> io::Result<()> {
    let (exe, args) = command
        .split_first()
        .ok_or_else(|| io::Error::other("a command is missing"))?;
    let answer = ask(program);
    if answer.is_none() {
        crate::enforce::notify(
            "Systems",
            format!("{program} starts without its automations: the service does not answer."),
        );
        // The message is sent by a thread that ends with this process.
        std::thread::sleep(Duration::from_millis(150));
    }
    let answer = answer.unwrap_or_default();
    if answer["state"] == "refused" {
        return Err(io::Error::other(format!(
            "not started: {}",
            answer["reason"].as_str().unwrap_or("refused")
        )));
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.args(args);
    if let Some(path) = answer["capture"].as_str()
        && let Ok(out) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        && let Ok(err) = out.try_clone()
    {
        let _ = out.set_len(0);
        cmd.stdout(out).stderr(err);
    }
    #[cfg(unix)]
    return Err(std::os::unix::process::CommandExt::exec(&mut cmd));
    #[cfg(windows)]
    {
        let status = match cmd.status() {
            // Needs administrator rights: Windows asks for them.
            Err(e) if e.raw_os_error() == Some(740) => {
                return crate::platform::shell_start(exe, &crate::platform::join_arguments(args))
                    .map_err(io::Error::other);
            }
            s => s?,
        };
        std::process::exit(status.code().unwrap_or(1));
    }
}
