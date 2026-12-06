//! Building blocks of the background service that every tuxhub tool shares:
//! the list of connected clients and the line reader. Unlike the Linux-only
//! tools, the lock and the listener live in `platform`, so this file works
//! with a Unix socket and a named pipe alike.

use crate::platform::Stream;
use serde_json::{Value, json};
use std::io::{BufRead, Read, Write};
use std::sync::{Arc, Mutex};

/// Longest line a client may send, without the line break.
pub(crate) const MAX_LINE: usize = 1 << 20;

pub(crate) type Writer = Arc<Mutex<Stream>>;

#[derive(Clone, Default)]
pub(crate) struct Clients(Arc<Mutex<Vec<(u64, Writer)>>>);

// Not every tool needs every method of this shared file.
#[allow(dead_code)]
impl Clients {
    pub(crate) fn add(&self, id: u64, w: Writer) {
        self.0.lock().unwrap().push((id, w));
    }

    pub(crate) fn remove(&self, id: u64) {
        self.0.lock().unwrap().retain(|(i, _)| *i != id);
    }

    pub(crate) fn contains(&self, id: u64) -> bool {
        self.0.lock().unwrap().iter().any(|(i, _)| *i == id)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.lock().unwrap().is_empty()
    }

    pub(crate) fn notify(&self, method: &str, params: Value) {
        self.notify_except(None, method, params);
    }

    /// Notifies every connection but `except`.
    pub(crate) fn notify_except(&self, except: Option<u64>, method: &str, params: Value) {
        let line = format!("{}\n", json!({ "method": method, "params": params }));
        self.0.lock().unwrap().retain(|(id, w)| {
            Some(*id) == except || w.lock().unwrap().write_all(line.as_bytes()).is_ok()
        });
    }

    /// Notifies connection `client` only.
    pub(crate) fn notify_one(&self, client: u64, method: &str, params: Value) {
        let line = format!("{}\n", json!({ "method": method, "params": params }));
        if let Some((_, w)) = self.0.lock().unwrap().iter().find(|(id, _)| *id == client) {
            let _ = w.lock().unwrap().write_all(line.as_bytes());
        }
    }
}

/// Reads one line of at most [`MAX_LINE`] bytes; `None` at the end, on an
/// error or for a longer line.
pub(crate) fn read_line(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> Option<()> {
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
