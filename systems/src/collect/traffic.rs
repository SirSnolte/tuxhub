//! What each process sends and receives, without administrator rights.
//!
//! The kernel counts the bytes of every TCP connection and tells them to
//! everyone (`sock_diag`, as `ss -i` shows them). The sockets in
//! `/proc/<pid>/fd` say whose connection it is. There are no such counters
//! for UDP, so calls, many games and HTTP/3 are missing here; the helper
//! counts them for programs with a network property. Connections within the
//! PC do not count.

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Instant;

/// Bytes received and sent.
pub type Bytes = (f64, f64);

#[derive(Debug, PartialEq)]
struct Socket {
    /// Unique for as long as the PC runs; inodes are used again.
    cookie: u64,
    inode: u32,
    uid: u32,
    received: u64,
    sent: u64,
}

#[derive(Default)]
pub struct Meter {
    last: HashMap<u64, (u64, u64)>,
    at: Option<Instant>,
    /// Process of each socket; `None` when it belongs to none of `pids`.
    owners: HashMap<u64, Option<u32>>,
    pids: HashSet<u32>,
    /// Time the last rates cover.
    pub seconds: f64,
}

impl Meter {
    /// Bytes per second since the last call, for those of `pids` that sent
    /// or received something.
    pub fn sample(&mut self, pids: HashSet<u32>) -> HashMap<u32, Bytes> {
        let mut sockets = Vec::new();
        for family in [libc::AF_INET, libc::AF_INET6] {
            match dump(family as u8) {
                Ok(s) => sockets.extend(s),
                Err(_) => return HashMap::new(),
            }
        }
        // SAFETY: getuid cannot fail.
        let uid = unsafe { libc::getuid() };
        sockets.retain(|s| s.uid == uid);
        let now = Instant::now();
        let seconds = self.at.replace(now).map(|t| (now - t).as_secs_f64());
        if pids.iter().any(|p| !self.pids.contains(p)) {
            // A new process may own a socket nobody did before.
            self.owners.retain(|_, o| o.is_some());
        }
        self.pids = pids;
        let out = match seconds {
            Some(s) => {
                self.seconds = s.max(0.1);
                self.rates(&sockets, self.seconds)
            }
            None => HashMap::new(),
        };
        self.last = sockets
            .iter()
            .map(|s| (s.cookie, (s.received, s.sent)))
            .collect();
        self.owners.retain(|c, _| self.last.contains_key(c));
        out
    }

    fn rates(&mut self, sockets: &[Socket], seconds: f64) -> HashMap<u32, Bytes> {
        // A connection that is new since the last call counts in full.
        let moved: Vec<(&Socket, u64, u64)> = sockets
            .iter()
            .filter_map(|s| {
                let (r, t) = self.last.get(&s.cookie).copied().unwrap_or((0, 0));
                let (r, t) = (s.received.saturating_sub(r), s.sent.saturating_sub(t));
                (r + t > 0).then_some((s, r, t))
            })
            .collect();
        if moved.iter().any(|m| !self.owners.contains_key(&m.0.cookie)) {
            let inodes = super::conns::sockets(self.pids.iter().copied());
            for (s, ..) in &moved {
                let owner = inodes.get(&u64::from(s.inode)).copied();
                self.owners.entry(s.cookie).or_insert(owner);
            }
        }
        let mut out: HashMap<u32, Bytes> = HashMap::new();
        for (s, r, t) in moved {
            if let Some(Some(pid)) = self.owners.get(&s.cookie)
                && self.pids.contains(pid)
            {
                let e = out.entry(*pid).or_default();
                e.0 += r as f64 / seconds;
                e.1 += t as f64 / seconds;
            }
        }
        out
    }
}

/// All TCP connections of one family with their counters.
fn dump(family: u8) -> io::Result<Vec<Socket>> {
    // nlmsghdr (16 bytes) and inet_diag_req_v2 (56 bytes).
    let mut request = [0u8; 72];
    request[0..4].copy_from_slice(&72u32.to_ne_bytes());
    request[4..6].copy_from_slice(&20u16.to_ne_bytes()); // SOCK_DIAG_BY_FAMILY
    let flags = (libc::NLM_F_REQUEST | libc::NLM_F_DUMP) as u16;
    request[6..8].copy_from_slice(&flags.to_ne_bytes());
    request[16] = family;
    request[17] = libc::IPPROTO_TCP as u8;
    request[18] = 1 << 1; // INET_DIAG_INFO
    // Every state except SYN_RECV, TIME_WAIT, CLOSE and LISTEN.
    let states: u32 = 0xfff & !(1 << 3 | 1 << 6 | 1 << 7 | 1 << 10);
    request[20..24].copy_from_slice(&states.to_ne_bytes());
    let mut out = Vec::new();
    // SAFETY: the new descriptor is owned; the buffers match their lengths.
    unsafe {
        let kind = libc::SOCK_RAW | libc::SOCK_CLOEXEC;
        let fd = libc::socket(libc::AF_NETLINK, kind, libc::NETLINK_SOCK_DIAG);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = OwnedFd::from_raw_fd(fd);
        // Never blocks the service.
        let wait = libc::timeval {
            tv_sec: 0,
            tv_usec: 200_000,
        };
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&raw const wait).cast(),
            size_of::<libc::timeval>() as u32,
        );
        if libc::send(fd.as_raw_fd(), request.as_ptr().cast(), request.len(), 0) < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = libc::recv(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0);
            if n <= 0 {
                return Err(io::Error::last_os_error());
            }
            if parse(&buf[..n as usize], &mut out)? {
                return Ok(out);
            }
        }
    }
}

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_ne_bytes(b.get(at..at + 2)?.try_into().ok()?).into())
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_ne_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// Reads the messages of one answer. Returns true after the last one.
fn parse(mut buf: &[u8], out: &mut Vec<Socket>) -> io::Result<bool> {
    while buf.len() >= 16 {
        let len = u32_at(buf, 0).unwrap_or(0) as usize;
        if len < 16 || len > buf.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        match u16_at(buf, 4) {
            Some(2) => return Err(io::Error::other("sock_diag is not available")),
            Some(3) => return Ok(true),
            _ => out.extend(socket(&buf[16..len])),
        }
        buf = buf.get(len.next_multiple_of(4)..).unwrap_or(&[]);
    }
    Ok(false)
}

/// One `inet_diag_msg` (72 bytes) with its attributes.
fn socket(m: &[u8]) -> Option<Socket> {
    let target = m.get(24..40)?;
    let ip = if i32::from(m[0]) == libc::AF_INET {
        IpAddr::from(Ipv4Addr::new(target[0], target[1], target[2], target[3]))
    } else {
        let v6: [u8; 16] = target.try_into().ok()?;
        Ipv6Addr::from(v6).to_canonical()
    };
    if ip.is_loopback() {
        return None;
    }
    let mut rest = m.get(72..)?;
    while rest.len() >= 4 {
        let len = u16_at(rest, 0)?;
        if len < 4 {
            return None;
        }
        if u16_at(rest, 2)? == 2 {
            // tcp_info: tcpi_bytes_acked and tcpi_bytes_received.
            let info = rest.get(4..len)?;
            return Some(Socket {
                cookie: u64_at(m, 44)?,
                inode: u32_at(m, 68)?,
                uid: u32_at(m, 64)?,
                sent: u64_at(info, 120)?,
                received: u64_at(info, 128)?,
            });
        }
        rest = rest.get(len.next_multiple_of(4)..)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(cookie: u64, received: u64, sent: u64) -> Socket {
        Socket {
            cookie,
            inode: 0,
            uid: 0,
            received,
            sent,
        }
    }

    #[test]
    fn rates_come_from_the_difference() {
        let mut m = Meter {
            last: HashMap::from([(1, (1000, 100))]),
            owners: HashMap::from([(1, Some(7)), (2, Some(7)), (3, None)]),
            pids: HashSet::from([7]),
            ..Meter::default()
        };
        let r = m.rates(&[s(1, 3000, 100), s(2, 0, 400), s(3, 99, 99)], 2.0);
        assert_eq!(r, HashMap::from([(7, (1000.0, 200.0))]));
    }

    #[test]
    fn broken_answers_are_refused() {
        let mut out = Vec::new();
        assert!(parse(&[0xff; 32], &mut out).is_err());
        assert!(!parse(&[0; 4], &mut out).unwrap());
        assert_eq!(socket(&[2; 60]), None);
        assert!(out.is_empty());
    }

    /// A real connection through an address of this PC that is not loopback.
    #[test]
    fn the_kernel_lists_connections() {
        for family in [libc::AF_INET, libc::AF_INET6] {
            dump(family as u8).expect("sock_diag works without rights");
        }
        use std::io::{Read, Write};
        let probe = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        if probe.connect("192.0.2.1:9").is_err() {
            return; // No network here.
        }
        let ip = probe.local_addr().unwrap().ip();
        let server = std::net::TcpListener::bind((ip, 0)).unwrap();
        let mut a = std::net::TcpStream::connect(server.local_addr().unwrap()).unwrap();
        let (mut b, _) = server.accept().unwrap();
        let me = std::process::id();
        let mut meter = Meter::default();
        meter.sample(HashSet::from([me]));
        a.write_all(&vec![1; 500_000]).unwrap();
        b.read_exact(&mut vec![0; 500_000]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let rates = meter.sample(HashSet::from([me]));
        let (received, sent) = rates[&me];
        assert!(received > 100_000.0 && sent > 100_000.0, "{rates:?}");
    }
}
