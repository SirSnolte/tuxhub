// Requests to the helper and the firewall table it writes. Shared by the
// helper and its client.

use serde::{Deserialize, Serialize};

#[cfg(windows)]
pub const PIPE: &str = r"\\.\pipe\tuxhub-systems-helper";
#[cfg(unix)]
pub const SOCKET: &str = "/run/tuxhub-systems-helper/helper.sock";
/// Raised when the requests change.
pub const PROTOCOL: u32 = 1;
pub const MAX_RULES: usize = 500;

/// Everything the helper can do.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "command", deny_unknown_fields)]
pub enum Request {
    #[serde(rename = "status")]
    Status {},
    /// Replaces all network rules of the calling user.
    #[serde(rename = "net.apply")]
    Apply { rules: Vec<Rule> },
    /// Bytes sent and received per program since the rules exist.
    #[serde(rename = "net.counters")]
    Counters {},
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Net {
    Block,
    Lan,
    Count,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Id of the program; its scope follows from it and the user.
    pub key: String,
    pub mode: Net,
    /// Local ports of connections that were open before the program was
    /// moved into its scope.
    #[serde(default)]
    pub tcp: Vec<u16>,
    #[serde(default)]
    pub udp: Vec<u16>,
    /// Program files; Windows tells programs apart by them.
    #[cfg(windows)]
    #[serde(default)]
    pub programs: Vec<String>,
}

/// Program files in one rule, and in all rules of one user.
#[cfg(windows)]
pub const MAX_FILES: usize = 50;
#[cfg(windows)]
pub const MAX_ALL_FILES: usize = 500;

/// A full path of a program file without wildcards.
#[cfg(windows)]
#[allow(dead_code)]
pub fn valid_program(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() > 7
        && p.is_char_boundary(b.len() - 4)
        && b.len() < 1000
        && b[0].is_ascii_alphabetic()
        && &b[1..3] == b":\\"
        && [".exe", ".com", ".scr"].contains(&p[p.len() - 4..].to_ascii_lowercase().as_str())
        && !p[2..].contains(['*', '?', '"', '<', '>', '|', ':', '/', '%'])
        && !p.contains(char::is_control)
}

pub fn valid_key(key: &str) -> bool {
    (1..=64).contains(&key.len())
        && !key.starts_with('-')
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The scope of a program below `/sys/fs/cgroup`.
#[cfg(unix)]
pub fn cgroup(uid: u32, key: &str) -> String {
    format!("user.slice/user-{uid}.slice/user@{uid}.service/app.slice/tuxhub-prog-{key}.scope")
}

#[cfg(unix)]
const LAN4: &str =
    "{ 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16, 224.0.0.0/4, 255.255.255.255 }";
#[cfg(unix)]
const LAN6: &str = "{ fe80::/10, fc00::/7, ff00::/8 }";

/// Every table starts with this; the user id follows.
#[cfg(unix)]
pub const TABLE: &str = "tuxhub_systems";

/// Name of the counter of a program; `dir` is `out` or `in`.
#[cfg(unix)]
pub fn counter(dir: &str, uid: u32, key: &str) -> String {
    format!("{dir}_{uid}_{}", key.replace('-', "_"))
}

/// The complete table of a user for `nft -f`, replacing the old one in one
/// step. Each user has an own one: nft refuses a table as a whole when a
/// scope in it ends at that moment. `rules` are checked and their scopes exist.
#[cfg(unix)]
pub fn table(uid: u32, rules: &[&Rule]) -> String {
    let table = format!("{TABLE}_{uid}");
    let out = format!("table inet {table}\ndelete table inet {table}\n");
    if rules.is_empty() {
        return out;
    }
    let (mut counters, mut output, mut input) = (String::new(), String::new(), String::new());
    for r in rules {
        let [sent, received] = ["out", "in"].map(|d| counter(d, uid, &r.key));
        let scope = format!("socket cgroupv2 level 5 \"{}\"", cgroup(uid, &r.key));
        counters += &format!("  counter {sent} {{ }}\n  counter {received} {{ }}\n");
        input += &format!("    iifname != \"lo\" {scope} counter name \"{received}\"\n");
        let mut who = vec![scope];
        for (protocol, ports) in [("tcp", &r.tcp), ("udp", &r.udp)] {
            if !ports.is_empty() && r.mode != Net::Count {
                let list: Vec<String> = ports.iter().map(u16::to_string).collect();
                who.push(format!(
                    "meta skuid {uid} {protocol} sport {{ {} }}",
                    list.join(", ")
                ));
            }
        }
        for w in who {
            match r.mode {
                Net::Block => {
                    output +=
                        &format!("    oifname != \"lo\" {w} reject with icmpx admin-prohibited\n")
                }
                Net::Lan => {
                    output += &format!(
                        "    oifname != \"lo\" ip daddr != {LAN4} {w} reject with icmpx admin-prohibited\n"
                    );
                    output += &format!(
                        "    oifname != \"lo\" ip6 daddr != {LAN6} {w} reject with icmpx admin-prohibited\n"
                    );
                }
                Net::Count => {}
            }
            if w.starts_with("socket") {
                output += &format!("    oifname != \"lo\" {w} counter name \"{sent}\"\n");
            }
        }
    }
    out + &format!(
        "table inet {table} {{\n{counters}  chain output {{\n    type filter hook output priority -5; policy accept;\n{output}  }}\n  \
         chain input {{\n    type filter hook input priority -5; policy accept;\n{input}  }}\n}}\n"
    )
}
