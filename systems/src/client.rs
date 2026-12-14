//! Connection to the background service, which is started on demand.

use crate::platform::{self, Stream};
use serde_json::{Value, json};
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Connects to the running service.
pub fn connect() -> io::Result<Stream> {
    platform::connect()
}

/// Connects to the service and starts it first if it is not running.
pub fn connect_or_start() -> io::Result<Stream> {
    if let Ok(s) = connect() {
        return Ok(s);
    }
    start_service()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match connect() {
            Ok(s) => return Ok(s),
            Err(e) if Instant::now() >= deadline => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("the service did not start ({e})"),
                ));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Starts the service as an independent process, so it outlives whichever of
/// the window and tuxhub is closed first.
pub fn start_service() -> io::Result<()> {
    start_service_at(&std::env::current_exe()?)
}

/// Like `start_service`, for the binary at `exe`.
pub fn start_service_at(exe: &Path) -> io::Result<()> {
    let mut cmd = Command::new(exe);
    cmd.arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = platform::spawn_detached(&mut cmd)?;
    // The service lives on on its own; collect the exit status of a second
    // instance that ends right away.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// An error answer of the service: the message, and the field it is about.
#[derive(Debug)]
pub struct Refused {
    pub message: String,
    pub field: Option<String>,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.field {
            Some(field) => write!(f, "{} ({field})", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for Refused {}

/// Sends a single request and waits for the reply, skipping notifications.
pub fn request(method: &str, params: Value) -> io::Result<Value> {
    let stream = connect_or_start()?;
    request_on(&stream, method, params)
}

pub fn request_on(stream: &Stream, method: &str, params: Value) -> io::Result<Value> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut w = stream;
    let line = json!({ "id": 1, "method": method, "params": params }).to_string() + "\n";
    w.write_all(line.as_bytes())?;
    for line in BufReader::new(stream).lines() {
        let msg: Value = serde_json::from_str(&line?).map_err(io::Error::other)?;
        if msg.get("id") != Some(&json!(1)) {
            continue;
        }
        if let Some(e) = msg.get("error") {
            return Err(io::Error::other(Refused {
                message: e
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_string(),
                field: e.get("field").and_then(Value::as_str).map(str::to_string),
            }));
        }
        return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
    }
    Err(io::Error::other("the service closed the connection"))
}

/// Asks a running service to stop and exit. Does nothing if none runs.
pub fn stop_service() {
    if let Ok(s) = connect() {
        let _ = request_on(&s, "quit", Value::Null);
        // Wait until the service has released its endpoint.
        let deadline = Instant::now() + Duration::from_secs(3);
        while connect().is_ok() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
