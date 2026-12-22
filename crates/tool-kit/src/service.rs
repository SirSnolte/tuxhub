//! Building blocks of the background service that every tuxhub tool shares:
//! the single-instance lock, the private live socket, the list of connected
//! clients and the threads that read their requests.

use crate::Failure;
use serde_json::{Value, json};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Longest line a client may send, without the line break.
const MAX_LINE: usize = 1 << 20;

/// Listens on `path`: creates its folder with mode 0700, replaces a socket
/// that nobody listens on, and never removes anything else.
pub fn bind(path: &Path) -> io::Result<UnixListener> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid socket path"))?;
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::other(format!(
                "{} is not a folder",
                dir.display()
            )));
        }
        Err(_) => {
            std::fs::create_dir_all(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_socket() => {
            if UnixStream::connect(path).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("{} is in use", path.display()),
                ));
            }
            std::fs::remove_file(path)?;
        }
        Ok(_) => {
            return Err(io::Error::other(format!(
                "{} exists and is not a socket; remove it to start the service",
                path.display()
            )));
        }
        Err(_) => {}
    }
    let server = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(server)
}

/// Takes an exclusive lock that is released when the process exits.
pub(crate) fn try_lock(path: &Path) -> io::Result<Option<std::fs::File>> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    let ok = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    Ok(ok.then_some(file))
}

pub type Writer = Arc<Mutex<UnixStream>>;

#[derive(Clone, Default)]
pub struct Clients(Arc<Mutex<Vec<(u64, Writer)>>>);

impl Clients {
    pub fn add(&self, id: u64, w: Writer) {
        self.0.lock().unwrap().push((id, w));
    }

    fn remove(&self, id: u64) {
        self.0.lock().unwrap().retain(|(i, _)| *i != id);
    }

    pub fn is_empty(&self) -> bool {
        self.0.lock().unwrap().is_empty()
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.notify_except(None, method, params);
    }

    /// Notifies every connection but `except`.
    pub fn notify_except(&self, except: Option<u64>, method: &str, params: Value) {
        let line = format!("{}\n", json!({ "method": method, "params": params }));
        self.0.lock().unwrap().retain(|(id, w)| {
            Some(*id) == except || w.lock().unwrap().write_all(line.as_bytes()).is_ok()
        });
    }

    /// Notifies connection `client` only.
    pub fn notify_one(&self, client: u64, method: &str, params: Value) {
        let line = format!("{}\n", json!({ "method": method, "params": params }));
        if let Some((_, w)) = self.0.lock().unwrap().iter().find(|(id, _)| *id == client) {
            let _ = w.lock().unwrap().write_all(line.as_bytes());
        }
    }
}

/// Reads one line of at most [`MAX_LINE`] bytes; `None` at the end, on an
/// error or for a longer line.
fn read_line(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> Option<()> {
    buf.clear();
    let n = reader
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', buf)
        .ok()?;
    if n == 0 || buf.last() != Some(&b'\n') {
        return None;
    }
    buf.pop();
    Some(())
}

/// A request of a client, to be answered through `reply` within 4 s.
pub struct Request {
    /// Connection the request came from.
    pub client: u64,
    pub method: String,
    pub params: Value,
    pub reply: Sender<Result<Value, Failure>>,
}

/// What [`serve`] reports to the service.
pub enum Event {
    Request(Request),
    /// A client disconnected.
    Left,
}

/// Accepts clients in the background and passes their requests to `handler`,
/// which returns `false` once the service has ended.
pub fn serve(
    server: UnixListener,
    clients: Clients,
    handler: impl Fn(Event) -> bool + Clone + Send + 'static,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name("accept".into())
        .spawn(move || accept(&server, &clients, &handler))
        .map(drop)
}

fn accept(
    server: &UnixListener,
    clients: &Clients,
    handler: &(impl Fn(Event) -> bool + Clone + Send + 'static),
) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    for stream in server.incoming() {
        let Ok(stream) = stream else {
            // Such as too many open files, which does not pass at once.
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let (Ok(read), true) = (
            stream.try_clone(),
            stream
                .set_write_timeout(Some(Duration::from_secs(1)))
                .is_ok(),
        ) else {
            continue;
        };
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let writer: Writer = Arc::new(Mutex::new(stream));
        clients.add(id, writer.clone());
        let (clients, handler) = (clients.clone(), handler.clone());
        let _ = std::thread::Builder::new()
            .name(format!("client-{id}"))
            .spawn(move || {
                serve_client(id, read, &writer, &handler);
                clients.remove(id);
                // Wakes up a client that is still blocked on its socket.
                let _ = writer.lock().unwrap().shutdown(std::net::Shutdown::Both);
                handler(Event::Left);
            });
    }
}

/// Answers the requests of one connection. A line that is too long or not a
/// JSON object closes it.
fn serve_client(client: u64, read: UnixStream, writer: &Writer, handler: &impl Fn(Event) -> bool) {
    let mut reader = BufReader::new(read);
    let mut buf = Vec::new();
    while read_line(&mut reader, &mut buf).is_some() {
        let Ok(mut msg @ Value::Object(_)) = serde_json::from_slice::<Value>(&buf) else {
            break;
        };
        let (reply, answer) = channel();
        let request = Request {
            client,
            method: msg["method"].as_str().unwrap_or_default().to_string(),
            params: msg["params"].take(),
            reply,
        };
        let id = msg.get("id").cloned();
        if !handler(Event::Request(request)) {
            break;
        }
        let result = answer
            .recv_timeout(Duration::from_secs(4))
            .unwrap_or_else(|_| Err("the service did not respond".into()));
        if let Some(id) = id {
            let reply = match result {
                Ok(r) => json!({ "id": id, "result": r }),
                Err(Failure {
                    message,
                    field: Some(field),
                }) => json!({ "id": id, "error": { "message": message, "field": field } }),
                Err(e) => json!({ "id": id, "error": { "message": e.message } }),
            };
            if writeln!(writer.lock().unwrap(), "{reply}").is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tuxhub-kit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn answers_requests_and_closes_on_garbage() {
        let dir = dir("serve");
        let path = dir.join("x.sock");
        let clients = Clients::default();
        let (left, gone) = channel();
        serve(bind(&path).unwrap(), clients.clone(), move |e| {
            match e {
                Event::Request(r) => {
                    let answer = match r.method.as_str() {
                        "echo" => Ok(r.params),
                        _ => Err(crate::on_field("method", "unknown")),
                    };
                    r.reply.send(answer).unwrap();
                }
                Event::Left => left.send(()).unwrap(),
            }
            true
        })
        .unwrap();
        for (path, mode) in [(dir.as_path(), 0o700), (path.as_path(), 0o600)] {
            let mode_now = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode_now, mode, "{}", path.display());
        }
        assert_eq!(bind(&path).unwrap_err().kind(), io::ErrorKind::AddrInUse);

        let mut c = UnixStream::connect(&path).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut lines = BufReader::new(c.try_clone().unwrap()).lines();
        // Without an id there is no answer.
        for line in [
            r#"{"method":"echo","params":1}"#,
            r#"{"id":7,"method":"echo","params":{"a":2}}"#,
            r#"{"id":8}"#,
        ] {
            writeln!(c, "{line}").unwrap();
        }
        let mut next =
            || -> Value { serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap() };
        assert_eq!(next(), json!({ "id": 7, "result": { "a": 2 } }));
        assert_eq!(
            next(),
            json!({ "id": 8, "error": { "message": "unknown", "field": "method" } })
        );
        clients.notify("news", json!(1));
        assert_eq!(next()["method"], "news");
        writeln!(c, "[1]").unwrap();
        assert!(lines.next().is_none());
        gone.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(clients.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_line_has_a_limit() {
        let mut buf = Vec::new();
        let mut fits = vec![b'x'; MAX_LINE];
        fits.push(b'\n');
        assert!(read_line(&mut fits.as_slice(), &mut buf).is_some());
        assert_eq!(buf.len(), MAX_LINE);
        let endless = vec![b'x'; MAX_LINE + 2];
        assert!(read_line(&mut endless.as_slice(), &mut buf).is_none());
    }
}
