//! The Systems helper: a small service with administrator rights that
//! blocks, limits or counts the network access of programs. It knows three
//! requests (see `rules.rs`), runs no scripts of the user, and answers only
//! the users that were entered at setup. A user can
//! only set rules for their own programs.
//!
//! The same program is the fan service (`fans`, own unit with fewer rights,
//! see `fans.rs`) and gives the fans back after it (`fans-restore`).

mod rules;

#[cfg(unix)]
#[path = "../src/fans/base/mod.rs"]
#[allow(dead_code, unused_imports)]
mod base;
#[cfg(unix)]
mod fans;

#[cfg(windows)]
mod windows;

#[cfg(windows)]
fn main() {
    if let Err(e) = windows::run() {
        eprintln!("tuxhub-systems-helper: {e}");
        std::process::exit(1);
    }
}

#[cfg(unix)]
fn main() {
    let result = match std::env::args().nth(1).as_deref() {
        None => linux::run(),
        Some("fans") => fans::run(),
        Some("fans-restore") => fans::restore(),
        Some(other) => Err(std::io::Error::other(format!("unknown command {other:?}"))),
    };
    if let Err(e) = result {
        eprintln!("tuxhub-systems-helper: {e}");
        std::process::exit(1);
    }
}

#[cfg(unix)]
mod linux {
    use crate::rules::{MAX_RULES, PROTOCOL, Request, Rule, SOCKET, cgroup, table, valid_key};
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, HashSet};
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const USERS: &str = "/etc/tuxhub-systems-helper.conf";
    const MAX_REQUEST: u64 = 1 << 20;

    #[derive(Default)]
    struct State {
        rules: BTreeMap<u32, Vec<Rule>>,
        /// Table in the kernel, to change it only when needed.
        loaded: String,
        /// Bytes counted by earlier tables: `(out, in)` per counter name.
        totals: BTreeMap<String, u64>,
    }

    pub fn run() -> io::Result<()> {
        let _ = std::fs::remove_file(SOCKET);
        let listener = UnixListener::bind(SOCKET)?;
        // Everyone may connect; each request is checked by its user id.
        std::fs::set_permissions(SOCKET, std::fs::Permissions::from_mode(0o666))?;
        let mut state = State::default();
        state.load()?;
        for stream in listener.incoming() {
            let stream = stream?;
            let answer = match handle(&stream, &mut state) {
                Ok(v) => json!({ "result": v }),
                Err(e) => json!({ "error": e }),
            };
            let _ = (&stream).write_all(format!("{answer}\n").as_bytes());
        }
        Ok(())
    }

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

    fn allowed(uid: u32) -> bool {
        std::fs::read_to_string(USERS).is_ok_and(|t| t.lines().any(|l| l.trim().parse() == Ok(uid)))
    }

    fn handle(stream: &UnixStream, state: &mut State) -> Result<Value, String> {
        let uid = peer(stream).filter(|u| allowed(*u)).ok_or("not allowed")?;
        // One slow client must not stop the others for long.
        let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
        let mut line = String::new();
        // The whole request within a second, not each part of it.
        BufReader::new(Within(stream, Instant::now() + Duration::from_secs(1)).take(MAX_REQUEST))
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        match serde_json::from_str(&line).map_err(|e| format!("invalid request: {e}"))? {
            Request::Status {} => {
                Ok(json!({ "protocol": PROTOCOL, "version": env!("CARGO_PKG_VERSION") }))
            }
            Request::Apply { rules } => {
                let mut keys = HashSet::new();
                if rules.len() > MAX_RULES
                    || rules.iter().any(|r| {
                        !valid_key(&r.key)
                            || !keys.insert(&r.key)
                            || r.tcp.len() + r.udp.len() > 5000
                    })
                {
                    return Err("invalid rules".into());
                }
                println!("user {uid}: {} network rules", rules.len());
                state.rules.insert(uid, rules);
                state.load().map_err(|e| e.to_string())?;
                Ok(json!(true))
            }
            Request::Counters {} => {
                let now = state.counted();
                let sum = |dir: &str, key: &str| {
                    let name = format!("{dir}_{uid}_{}", key.replace('-', "_"));
                    now.get(&name).copied().unwrap_or(0)
                        + state.totals.get(&name).copied().unwrap_or(0)
                };
                let keys = state.rules.get(&uid).into_iter().flatten().map(|r| &r.key);
                Ok(keys
                    .map(|k| {
                        (
                            k.clone(),
                            json!({ "out": sum("out", k), "in": sum("in", k) }),
                        )
                    })
                    .collect())
            }
        }
    }

    impl State {
        /// Writes the table when it changed. Rules whose scope is gone are
        /// left out: their program ended.
        fn load(&mut self) -> io::Result<()> {
            let rules: Vec<(u32, Rule)> = self
                .rules
                .iter()
                .flat_map(|(u, l)| l.iter().map(|r| (*u, r.clone())))
                .collect();
            let exists =
                |u: u32, r: &Rule| std::path::Path::new("/sys/fs/cgroup").join(cgroup(u, &r.key));
            let rules: Vec<_> = rules
                .into_iter()
                .filter(|(u, r)| exists(*u, r).is_dir())
                .collect();
            // The kernel keeps a scope by its number, so a new scope of the
            // same name needs a new table.
            let numbers: Vec<u64> = rules
                .iter()
                .filter_map(|(u, r)| {
                    Some(std::os::unix::fs::MetadataExt::ino(
                        &std::fs::metadata(exists(*u, r)).ok()?,
                    ))
                })
                .collect();
            let text = table(&rules);
            let loaded = format!("{numbers:?}{text}");
            if loaded == self.loaded {
                return Ok(());
            }
            for (name, bytes) in self.counted() {
                *self.totals.entry(name).or_default() += bytes;
            }
            let mut nft = Command::new("/usr/sbin/nft")
                .args(["-f", "-"])
                .stdin(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            nft.stdin
                .take()
                .expect("piped")
                .write_all(text.as_bytes())?;
            let out = nft.wait_with_output()?;
            if !out.status.success() {
                return Err(io::Error::other(format!(
                    "nft: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            self.loaded = loaded;
            Ok(())
        }

        /// Counters of the table in the kernel, in bytes.
        fn counted(&self) -> BTreeMap<String, u64> {
            let out = Command::new("/usr/sbin/nft")
                .args(["-j", "list", "counters", "table", "inet", "tuxhub_systems"])
                .stderr(Stdio::null())
                .output();
            let json: Value = out
                .ok()
                .and_then(|o| serde_json::from_slice(&o.stdout).ok())
                .unwrap_or_default();
            json["nftables"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    Some((
                        c["counter"]["name"].as_str()?.to_string(),
                        c["counter"]["bytes"].as_u64()?,
                    ))
                })
                .collect()
        }
    }
}
