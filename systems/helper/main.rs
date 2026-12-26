//! The Systems helper: a small service with administrator rights that
//! blocks, limits or counts the network access of programs. It knows three
//! requests (see `rules.rs`), runs no scripts of the user, and answers only
//! the users that were entered at setup. A user can
//! only set rules for their own programs.
//!
//! The same program is the fan service (`fans`, own unit with fewer rights,
//! see `fans.rs`) and gives the fans back after it (`fans-restore`).

mod rules;

#[path = "../src/fans/base/mod.rs"]
#[allow(dead_code, unused_imports)]
mod base;
#[cfg(unix)]
mod fans;
#[cfg(unix)]
mod serve;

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
    use crate::rules::{
        MAX_RULES, PROTOCOL, Request, Rule, SOCKET, TABLE, cgroup, counter, table, valid_key,
    };
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, HashSet};
    use std::io::{self, Write};
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::Mutex;

    const NFT: &str = "/usr/sbin/nft";
    const MAX_REQUEST: usize = 1 << 20;

    /// The rules of one user, in a table of their own.
    #[derive(Default)]
    struct User {
        rules: Vec<Rule>,
        /// Table in the kernel, to change it only when needed.
        loaded: String,
        /// Bytes counted by earlier tables, per counter name.
        totals: BTreeMap<String, u64>,
    }

    pub fn run() -> io::Result<()> {
        let listener = crate::serve::bind(Path::new(SOCKET))?;
        remove_tables();
        let users = Mutex::new(BTreeMap::<u32, User>::new());
        crate::serve::serve(
            &listener,
            Path::new(crate::serve::USERS),
            MAX_REQUEST,
            |uid, line| {
                let request =
                    serde_json::from_str(line).map_err(|e| format!("invalid request: {e}"))?;
                let mut users = users.lock().unwrap_or_else(|e| e.into_inner());
                handle(uid, request, users.entry(uid).or_default())
            },
        );
        Ok(())
    }

    /// Tables of an earlier run of the helper.
    fn remove_tables() {
        let out = Command::new(NFT).args(["list", "tables"]).output();
        let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
        for name in text
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.strip_prefix("table inet "))
            .filter(|n| n.starts_with(TABLE))
        {
            let _ = Command::new(NFT)
                .args(["delete", "table", "inet", name])
                .status();
        }
    }

    fn handle(uid: u32, request: Request, user: &mut User) -> Result<Value, String> {
        match request {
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
                user.rules = rules;
                user.load(uid).map_err(|e| e.to_string())?;
                Ok(json!(true))
            }
            Request::Counters {} => {
                let now = counted(uid);
                let sum = |dir: &str, key: &str| {
                    let name = counter(dir, uid, key);
                    now.get(&name).copied().unwrap_or(0)
                        + user.totals.get(&name).copied().unwrap_or(0)
                };
                Ok(user
                    .rules
                    .iter()
                    .map(|r| {
                        (
                            r.key.clone(),
                            json!({ "out": sum("out", &r.key), "in": sum("in", &r.key) }),
                        )
                    })
                    .collect())
            }
        }
    }

    impl User {
        /// Writes the table when it changed. Rules whose scope is gone are
        /// left out: their program ended.
        fn load(&mut self, uid: u32) -> io::Result<()> {
            // The kernel keeps a scope by its number, so a new scope of the
            // same name needs a new table.
            let number = |r: &Rule| {
                let dir = Path::new("/sys/fs/cgroup").join(cgroup(uid, &r.key));
                let meta = std::fs::metadata(dir).ok().filter(|m| m.is_dir())?;
                Some(std::os::unix::fs::MetadataExt::ino(&meta))
            };
            let (numbers, rules): (Vec<u64>, Vec<&Rule>) = self
                .rules
                .iter()
                .filter_map(|r| Some((number(r)?, r)))
                .unzip();
            let text = table(uid, &rules);
            let loaded = format!("{numbers:?}{text}");
            if loaded != self.loaded {
                let counted = counted(uid);
                replace(&text)?;
                self.loaded = loaded;
                for (name, bytes) in counted {
                    *self.totals.entry(name).or_default() += bytes;
                }
            }
            // Only of programs that still have a rule, or this would grow
            // with every name ever used.
            let names: HashSet<String> = (self.rules.iter())
                .flat_map(|r| ["out", "in"].map(|d| counter(d, uid, &r.key)))
                .collect();
            self.totals.retain(|name, _| names.contains(name));
            Ok(())
        }
    }

    fn replace(table: &str) -> io::Result<()> {
        let mut nft = Command::new(NFT)
            .args(["-f", "-"])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        nft.stdin
            .take()
            .expect("piped")
            .write_all(table.as_bytes())?;
        let out = nft.wait_with_output()?;
        if out.status.success() {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "nft: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }

    /// Counters of a user's table in the kernel, in bytes.
    fn counted(uid: u32) -> BTreeMap<String, u64> {
        let out = Command::new(NFT)
            .args(["-j", "list", "counters", "table", "inet"])
            .arg(format!("{TABLE}_{uid}"))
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

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn totals_hold_only_programs_with_a_rule() {
            let rule = |key: &str| serde_json::from_value(json!({ "key": key, "mode": "count" }));
            // No scope exists and the table is the loaded one: no nft runs.
            let mut user = User {
                rules: vec![rule("here").unwrap()],
                loaded: format!("[]{}", table(4_000_000, &[])),
                totals: ["out_4000000_here", "in_4000000_gone"]
                    .map(|n| (n.to_string(), 5))
                    .into(),
            };
            user.load(4_000_000).unwrap();
            let names: Vec<&String> = user.totals.keys().collect();
            assert_eq!(names, ["out_4000000_here"]);
        }
    }
}
