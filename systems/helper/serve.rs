//! Answers requests on a socket everybody may connect to: one JSON line per
//! connection, only for the users entered at setup. Each connection has its
//! own short thread, so one that says nothing holds up nobody else.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Users listed at setup, one user id per line.
pub const USERS: &str = "/etc/tuxhub-systems-helper.conf";
/// Time for the whole request, and again for the answer.
const LIMIT: Duration = Duration::from_secs(1);
/// Open connections of one user.
const PER_USER: usize = 8;

/// Reads until a point in time.
struct Within<'a>(&'a UnixStream, Instant);

impl Read for Within<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.1.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.0.set_read_timeout(Some(left))?;
        self.0.read(buf)
    }
}

/// User id of the other side, from the kernel.
fn peer(stream: &UnixStream) -> Option<u32> {
    let mut c = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the structure and its length are valid for the call.
    let r = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut c).cast(),
            &mut len,
        )
    };
    (r == 0).then_some(c.uid)
}

fn allowed(users: &Path, uid: u32) -> bool {
    std::fs::read_to_string(users).is_ok_and(|t| t.lines().any(|l| l.trim().parse() == Ok(uid)))
}

/// One request: the whole line within a second.
fn read(stream: &UnixStream, max: usize) -> Result<String, String> {
    let mut line = String::new();
    BufReader::new(Within(stream, Instant::now() + LIMIT).take(max as u64 + 1))
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    if line.len() > max {
        return Err("request too large".into());
    }
    Ok(line)
}

fn reply(mut stream: &UnixStream, answer: Result<Value, String>) {
    let answer = match answer {
        Ok(v) => json!({ "result": v }),
        Err(e) => json!({ "error": e }),
    };
    let _ = stream.set_write_timeout(Some(LIMIT));
    let _ = stream.write_all(format!("{answer}\n").as_bytes());
}

pub fn bind(socket: &Path) -> io::Result<UnixListener> {
    let _ = std::fs::remove_file(socket);
    let listener = UnixListener::bind(socket)?;
    // Everyone may connect; each request is checked by its user id.
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o666))?;
    Ok(listener)
}

/// Serves until the process ends. `handle` gets the user and the request,
/// at most `max` bytes.
pub fn serve(
    listener: &UnixListener,
    users: &Path,
    max: usize,
    handle: impl Fn(u32, &str) -> Result<Value, String> + Sync,
) {
    let open = Mutex::new(BTreeMap::<u32, usize>::new());
    let count = |uid: u32, change: isize| {
        let mut open = open.lock().unwrap_or_else(|e| e.into_inner());
        let n = open.entry(uid).or_default();
        *n = n.saturating_add_signed(change);
        *n
    };
    let (handle, count) = (&handle, &count);
    std::thread::scope(|scope| {
        for stream in listener.incoming().flatten() {
            let Some(uid) = peer(&stream).filter(|u| allowed(users, *u)) else {
                reply(&stream, Err("not allowed".into()));
                continue;
            };
            if count(uid, 1) > PER_USER {
                count(uid, -1);
                // Closed without an answer, which could take its time as well.
                continue;
            }
            let work = move || {
                let answer = read(&stream, max).and_then(|line| {
                    // A request that fails must not take its place along.
                    let run = std::panic::AssertUnwindSafe(|| handle(uid, &line));
                    std::panic::catch_unwind(run).unwrap_or_else(|_| Err("failed".into()))
                });
                reply(&stream, answer);
                count(uid, -1);
            };
            if let Err(e) = std::thread::Builder::new().spawn_scoped(scope, work) {
                eprintln!("no thread for a request: {e}");
                count(uid, -1);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_connections_hold_up_nobody_and_are_few() {
        let dir = std::env::temp_dir().join(format!("tuxhub-serve-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (socket, users) = (dir.join("s"), dir.join("users"));
        let own = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(&dir).unwrap());
        std::fs::write(&users, format!("{own}\n")).unwrap();
        let listener = bind(&socket).unwrap();
        let list = users.clone();
        std::thread::spawn(move || {
            serve(&listener, &list, 100, |uid, line| {
                assert!(line != "panic\n");
                Ok(json!([uid, line.trim()]))
            });
        });
        let ask = |text: &str| {
            let mut s = UnixStream::connect(&socket).unwrap();
            let _ = s.write_all(text.as_bytes());
            let mut answer = String::new();
            let _ = s.read_to_string(&mut answer);
            answer
        };
        let hello = format!("{{\"result\":[{own},\"hi\"]}}\n");
        let silent: Vec<_> = (0..PER_USER - 1)
            .map(|_| UnixStream::connect(&socket).unwrap())
            .collect();
        let start = Instant::now();
        assert_eq!(ask("hi\n"), hello);
        assert!(start.elapsed() < LIMIT / 2, "{:?}", start.elapsed());
        let more = UnixStream::connect(&socket).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(ask("hi\n"), "", "one too many");
        // They all end by themselves after a second.
        std::thread::sleep(LIMIT + Duration::from_millis(300));
        drop((silent, more));
        assert_eq!(ask("hi\n"), hello);
        assert!(ask(&"x".repeat(200)).contains("too large"));
        for _ in 0..PER_USER + 1 {
            assert_eq!(ask("panic\n"), "{\"error\":\"failed\"}\n");
        }
        assert_eq!(ask("hi\n"), hello);
        std::fs::write(&users, "1\n").unwrap();
        assert!(ask("hi\n").contains("not allowed"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
