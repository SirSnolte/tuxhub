//! Open network connections of processes: remote address, port, protocol
//! and state. Linux reads `/proc/net/*` and the sockets of the processes
//! (own processes only); Windows asks the TCP tables of the IP helper.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Connection {
    pub pid: u32,
    /// `tcp` or `udp`.
    pub protocol: &'static str,
    pub local: String,
    pub remote: String,
    pub state: String,
}

/// At most this many connections are returned.
const MAX: usize = 500;

/// The sockets that processes have open, by inode.
#[cfg(unix)]
pub(crate) fn sockets(pids: impl Iterator<Item = u32>) -> std::collections::HashMap<u64, u32> {
    let mut inodes = std::collections::HashMap::new();
    for pid in pids {
        for e in std::fs::read_dir(format!("/proc/{pid}/fd"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Ok(target) = std::fs::read_link(e.path())
                && let Some(inode) = target
                    .to_str()
                    .and_then(|t| t.strip_prefix("socket:["))
                    .and_then(|t| t.strip_suffix(']'))
                    .and_then(|t| t.parse().ok())
            {
                inodes.insert(inode, pid);
            }
        }
    }
    inodes
}

#[cfg(unix)]
pub fn of(pids: &[u32]) -> Vec<Connection> {
    let inodes = sockets(pids.iter().copied());
    let mut out = Vec::new();
    for (file, protocol) in [
        ("tcp", "tcp"),
        ("tcp6", "tcp"),
        ("udp", "udp"),
        ("udp6", "udp"),
    ] {
        let Ok(text) = std::fs::read_to_string(format!("/proc/net/{file}")) else {
            continue;
        };
        for row in parse_proc_net(&text) {
            if let Some(pid) = inodes.get(&row.inode) {
                out.push(Connection {
                    pid: *pid,
                    protocol,
                    local: row.local,
                    remote: row.remote,
                    state: row.state,
                });
            }
        }
    }
    out.truncate(MAX);
    out
}

#[cfg(any(unix, test))]
pub(crate) struct NetRow {
    pub local: String,
    pub remote: String,
    pub state: String,
    pub inode: u64,
}

/// `0100007F:0035` (little-endian hex address and port) as `127.0.0.1:53`.
#[cfg(any(unix, test))]
pub(crate) fn parse_address(hex: &str) -> Option<String> {
    let (addr, port) = hex.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let bytes: Vec<u8> = (0..addr.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(addr.get(i..i + 2)?, 16).ok())
        .collect::<Option<_>>()?;
    use std::net::IpAddr;
    let ip: IpAddr = match bytes.len() {
        4 => IpAddr::from([bytes[3], bytes[2], bytes[1], bytes[0]]),
        16 => {
            // Four little-endian 32-bit words.
            let mut b = [0u8; 16];
            for w in 0..4 {
                for i in 0..4 {
                    b[w * 4 + i] = bytes[w * 4 + 3 - i];
                }
            }
            let v6 = std::net::Ipv6Addr::from(b);
            v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4)
        }
        _ => return None,
    };
    Some(match ip {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    })
}

#[cfg(any(unix, test))]
fn tcp_state(code: &str) -> &'static str {
    match code {
        "01" => "established",
        "02" => "syn-sent",
        "03" => "syn-received",
        "04" => "fin-wait",
        "05" => "fin-wait",
        "06" => "time-wait",
        "07" => "closed",
        "08" => "close-wait",
        "09" => "last-ack",
        "0A" => "listen",
        "0B" => "closing",
        _ => "other",
    }
}

#[cfg(any(unix, test))]
pub(crate) fn parse_proc_net(text: &str) -> Vec<NetRow> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            Some(NetRow {
                local: parse_address(f.get(1)?)?,
                remote: parse_address(f.get(2)?)?,
                state: tcp_state(f.get(3)?).to_string(),
                inode: f.get(9)?.parse().ok()?,
            })
        })
        .collect()
}

#[cfg(windows)]
pub fn of(pids: &[u32]) -> Vec<Connection> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
    };
    use windows_sys::Win32::Networking::WinSock::AF_INET;
    let mut out = Vec::new();
    // SAFETY: the first call asks for the size; the buffer is u64-aligned
    // and holds the table, read within the count it reports.
    unsafe {
        let mut size = 0u32;
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            AF_INET as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if size == 0 {
            return out;
        }
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        if GetExtendedTcpTable(
            buf.as_mut_ptr().cast(),
            &mut size,
            0,
            AF_INET as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        ) != 0
        {
            return out;
        }
        let table = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
        let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
        let addr = |ip: u32, port: u32| {
            let ip = std::net::Ipv4Addr::from(u32::from_be(ip));
            format!("{ip}:{}", u16::from_be(port as u16))
        };
        for r in rows {
            if !pids.contains(&r.dwOwningPid) {
                continue;
            }
            out.push(Connection {
                pid: r.dwOwningPid,
                protocol: "tcp",
                local: addr(r.dwLocalAddr, r.dwLocalPort),
                remote: addr(r.dwRemoteAddr, r.dwRemotePort),
                state: match r.dwState {
                    2 => "listen",
                    5 => "established",
                    11 => "time-wait",
                    8 => "close-wait",
                    _ => "other",
                }
                .to_string(),
            });
        }
    }
    out.truncate(MAX);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_net_rows_are_decoded() {
        let text = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
           0: 0100007F:0035 00000000:0000 0A 00000000:00000000 00:00000000 00000000   193        0 23456 1 0\n\
           1: 0501A8C0:D2F4 22B0E68E:01BB 01 00000000:00000000 00:00000000 00000000  1000        0 98765 1 0\n";
        let rows = parse_proc_net(text);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[0].local.as_str(), rows[0].state.as_str()),
            ("127.0.0.1:53", "listen")
        );
        assert_eq!(rows[1].remote, "142.230.176.34:443");
        assert_eq!(rows[1].inode, 98765);
        assert_eq!(
            parse_address("00000000000000000000000001000000:0050").as_deref(),
            Some("[::1]:80")
        );
        assert_eq!(
            parse_address("0000000000000000FFFF00000100007F:0050").as_deref(),
            Some("127.0.0.1:80")
        );
    }
}
