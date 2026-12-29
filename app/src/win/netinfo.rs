//! Each process's network connections: who it talks to, and how fast.
//!
//! The connections and their addresses need no rights. Byte counts come from
//! Windows' per-connection TCP statistics, which only an administrator may
//! switch on, so without that the speeds are unknown (never guessed). UDP
//! (some video and games) isn't counted. Addresses are looked up as names on
//! a thread of their own; they stay on screen and are never logged or sent.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::Networking::WinSock::{GetNameInfoW, WSAStartup, NI_NAMEREQD, SOCKADDR, WSADATA};

use super::guard::Worker;

const ESTABLISHED: u32 = 5;
const NAMES_CAP: usize = 1000;

/// One process's connections.
#[derive(Debug, Default, Clone)]
pub struct PidNet {
    pub count: u32,
    /// Bytes per second. None until measured, or without the rights.
    pub down: Option<u64>,
    pub up: Option<u64>,
    /// Remote addresses, each once, the internet's first.
    pub remotes: Vec<IpAddr>,
}

/// The row in the form the statistics functions take.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Row {
    V4([u32; 5]),
    V6([u32; 13]),
}

type Names = Arc<Mutex<HashMap<IpAddr, Option<String>>>>;

/// The longest one lookup can take: Windows gives up long before.
const STUCK_SECS: u64 = 120;

fn lock(n: &Names) -> std::sync::MutexGuard<'_, HashMap<IpAddr, Option<String>>> {
    n.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
pub struct Net {
    before: HashMap<Row, (u64, u64)>,
    at: Option<Instant>,
    names: Names,
    ask: Option<Sender<IpAddr>>,
    worker: Option<Worker>,
}

/// (row, pid, remote address) of every open connection.
fn table() -> Vec<(Row, u32, IpAddr)> {
    let mut out = Vec::new();
    for family in [2u32, 23] {
        let mut size = 0u32;
        // SAFETY: the first call only asks for the size; the second gets a
        // buffer at least that big, and rows are read within its length.
        unsafe {
            GetExtendedTcpTable(std::ptr::null_mut(), &mut size, 0, family, TCP_TABLE_OWNER_PID_CONNECTIONS, 0);
            if size == 0 {
                continue;
            }
            let mut buf = vec![0u32; size as usize / 4 + 64];
            size = (buf.len() * 4) as u32;
            if GetExtendedTcpTable(buf.as_mut_ptr() as *mut _, &mut size, 0, family, TCP_TABLE_OWNER_PID_CONNECTIONS, 0) != 0 {
                continue;
            }
            let n = buf[0] as usize;
            let words = if family == 2 { 6 } else { 14 };
            out.extend(buf[1..].chunks_exact(words).take(n).filter_map(|r| if family == 2 { row4(r) } else { row6(r) }));
        }
    }
    out
}

/// state, local address and port, remote address and port, pid.
fn row4(r: &[u32]) -> Option<(Row, u32, IpAddr)> {
    (r[0] == ESTABLISHED).then(|| {
        let ip = IpAddr::V4(Ipv4Addr::from(r[3].to_ne_bytes()));
        (Row::V4([r[0], r[1], r[2], r[3], r[4]]), r[5], ip)
    })
}

/// local address, scope, port, remote address, scope, port, state, pid.
fn row6(r: &[u32]) -> Option<(Row, u32, IpAddr)> {
    (r[12] == ESTABLISHED).then(|| {
        let mut b = [0u8; 16];
        for (i, w) in r[6..10].iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&w.to_ne_bytes());
        }
        let ip = Ipv6Addr::from(b);
        let ip = ip.to_ipv4_mapped().map_or(IpAddr::V6(ip), IpAddr::V4);
        let mut row = [0u32; 13];
        row[0] = r[12];
        row[1..13].copy_from_slice(&r[0..12]);
        (Row::V6(row), r[13], ip)
    })
}

/// Bytes (received, sent) since counting was switched on for this row.
fn counted(row: &Row) -> Option<(u64, u64)> {
    let on = TCP_ESTATS_DATA_RW_v0 { EnableCollection: 1 };
    // SAFETY: the row has the layout of the struct the function takes, and
    // every buffer is passed with its own size.
    unsafe {
        let mut data: TCP_ESTATS_DATA_ROD_v0 = std::mem::zeroed();
        let size = std::mem::size_of::<TCP_ESTATS_DATA_ROD_v0>() as u32;
        let rw = &on as *const _ as *const u8;
        let rw_size = std::mem::size_of::<TCP_ESTATS_DATA_RW_v0>() as u32;
        let out = &mut data as *mut _ as *mut u8;
        let failed = match row {
            Row::V4(r) => {
                let r = r.as_ptr() as *const MIB_TCPROW_LH;
                SetPerTcpConnectionEStats(r, TcpConnectionEstatsData, rw, 0, rw_size, 0) != 0
                    || GetPerTcpConnectionEStats(r, TcpConnectionEstatsData, std::ptr::null_mut(), 0, 0, std::ptr::null_mut(), 0, 0, out, 0, size) != 0
            }
            Row::V6(r) => {
                let r = r.as_ptr() as *const MIB_TCP6ROW;
                SetPerTcp6ConnectionEStats(r, TcpConnectionEstatsData, rw, 0, rw_size, 0) != 0
                    || GetPerTcp6ConnectionEStats(r, TcpConnectionEstatsData, std::ptr::null_mut(), 0, 0, std::ptr::null_mut(), 0, 0, out, 0, size) != 0
            }
        };
        (!failed).then_some((data.DataBytesIn, data.DataBytesOut))
    }
}

/// How much each process moved over the network between two readings, for
/// the Activity graph. It keeps its own totals, so the Network screen's
/// faster readings don't disturb it. Administrators only.
#[derive(Default)]
pub struct Moved {
    before: HashMap<Row, (u64, u64)>,
}

impl Moved {
    /// Bytes both ways since the last call, by process id. A connection
    /// counts from when it was first seen; what a program sends to this PC
    /// itself doesn't go over the network and is left out.
    pub fn read(&mut self) -> HashMap<u32, u64> {
        let now = table()
            .into_iter()
            .filter(|(_, _, ip)| !ip.is_loopback())
            .filter_map(|(row, pid, _)| counted(&row).map(|total| (row, pid, total)))
            .collect();
        self.add_up(now)
    }

    fn add_up(&mut self, now: Vec<(Row, u32, (u64, u64))>) -> HashMap<u32, u64> {
        let mut out: HashMap<u32, u64> = HashMap::new();
        let mut next = HashMap::with_capacity(now.len());
        for (row, pid, total) in now {
            if let Some(old) = self.before.get(&row) {
                // Smaller than before: another connection on the same ports.
                let bytes = total.0.saturating_sub(old.0).saturating_add(total.1.saturating_sub(old.1));
                if bytes > 0 {
                    let sum = out.entry(pid).or_default();
                    *sum = sum.saturating_add(bytes);
                }
            }
            next.insert(row, total);
        }
        self.before = next;
        out
    }
}

/// Smaller sorts first: the internet, then the local network, then this PC.
fn nearness(ip: &IpAddr) -> u8 {
    match ip {
        _ if ip.is_loopback() => 2,
        IpAddr::V4(a) if a.is_private() || a.is_link_local() => 1,
        IpAddr::V6(a) if (a.segments()[0] & 0xFE00) == 0xFC00 || (a.segments()[0] & 0xFFC0) == 0xFE80 => 1,
        _ => 0,
    }
}

impl Net {
    /// Reads every connection. `speeds` only when running as administrator.
    pub fn read(&mut self, speeds: bool) -> HashMap<u32, PidNet> {
        let now = Instant::now();
        let secs = self.at.map(|t| now.duration_since(t).as_secs_f64()).filter(|s| *s > 0.2);
        let mut next = HashMap::new();
        let mut out: HashMap<u32, PidNet> = HashMap::new();
        for (row, pid, ip) in table() {
            let p = out.entry(pid).or_default();
            p.count += 1;
            if !p.remotes.contains(&ip) {
                p.remotes.push(ip);
            }
            if !speeds {
                continue;
            }
            let Some(total) = counted(&row) else { continue };
            if let (Some(secs), Some(old)) = (secs, self.before.get(&row)) {
                let rate = |new: u64, old: u64| (new.saturating_sub(old) as f64 / secs) as u64;
                *p.down.get_or_insert(0) += rate(total.0, old.0);
                *p.up.get_or_insert(0) += rate(total.1, old.1);
            }
            next.insert(row, total);
        }
        for p in out.values_mut() {
            p.remotes.sort_by_key(nearness);
        }
        self.before = next;
        self.at = Some(now);
        out
    }

    /// "server.example.com  +2", or the address while (or if) it has no name.
    pub fn address(&mut self, p: &PidNet) -> String {
        let Some(&ip) = p.remotes.first() else { return String::new() };
        let text = if ip.is_loopback() { monitor_core::i18n::tr("this PC").to_string() } else { self.name(ip).unwrap_or_else(|| ip.to_string()) };
        match p.remotes.len() {
            1 => text,
            n => format!("{text}  +{}", n - 1),
        }
    }

    fn name(&mut self, ip: IpAddr) -> Option<String> {
        let mut names = lock(&self.names);
        if let Some(known) = names.get(&ip) {
            return known.clone();
        }
        if names.len() >= NAMES_CAP {
            names.clear();
        }
        names.insert(ip, None);
        drop(names);
        if self.ask.is_none() {
            let worker = self.worker.get_or_insert_with(|| Worker::new("address name", STUCK_SECS));
            self.ask = resolver(self.names.clone(), worker);
        }
        if let Some(ask) = &self.ask {
            let _ = ask.send(ip);
        }
        None
    }

    /// Lets go of a thread that is stuck. The next address starts another.
    pub fn check(&mut self, passed: std::time::Duration) {
        if self.worker.as_mut().is_some_and(|w| w.stuck(passed)) {
            self.ask = None;
            // Those still waited for may be asked again.
            lock(&self.names).retain(|_, name| name.is_some());
        }
    }
}

/// A thread that turns addresses into names, one at a time (it can be slow).
fn resolver(names: Names, worker: &mut Worker) -> Option<Sender<IpAddr>> {
    let (tx, rx) = channel::<IpAddr>();
    let started = worker.spawn(128 * 1024, move |pulse| {
        // SAFETY: plain out-struct.
        unsafe {
            let mut data: WSADATA = std::mem::zeroed();
            WSAStartup(0x0202, &mut data);
        }
        for ip in rx {
            pulse.begin();
            let name = lookup(ip);
            if pulse.retired() {
                return;
            }
            if let Some(name) = name {
                lock(&names).insert(ip, Some(name));
            }
            pulse.rest();
        }
    });
    started.then_some(tx)
}

#[repr(C)]
struct Addr4 {
    family: u16,
    port: u16,
    addr: [u8; 4],
    zero: [u8; 8],
}

#[repr(C)]
struct Addr6 {
    family: u16,
    port: u16,
    flow: u32,
    addr: [u8; 16],
    scope: u32,
}

fn lookup(ip: IpAddr) -> Option<String> {
    let mut host = [0u16; 256];
    let ask = |sa: *const SOCKADDR, len: usize, host: &mut [u16; 256]| {
        // SAFETY: a socket address of the stated size, and a buffer of the
        // stated length.
        unsafe { GetNameInfoW(sa, len as i32, host.as_mut_ptr(), host.len() as u32, std::ptr::null_mut(), 0, NI_NAMEREQD as i32) == 0 }
    };
    let ok = match ip {
        IpAddr::V4(a) => {
            let s = Addr4 { family: 2, port: 0, addr: a.octets(), zero: [0; 8] };
            ask(&s as *const _ as *const SOCKADDR, std::mem::size_of::<Addr4>(), &mut host)
        }
        IpAddr::V6(a) => {
            let s = Addr6 { family: 23, port: 0, flow: 0, addr: a.octets(), scope: 0 };
            ask(&s as *const _ as *const SOCKADDR, std::mem::size_of::<Addr6>(), &mut host)
        }
    };
    let len = host.iter().position(|c| *c == 0).unwrap_or(0);
    (ok && len > 0).then(|| String::from_utf16_lossy(&host[..len]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(b: [u8; 4]) -> u32 {
        u32::from_ne_bytes(b)
    }

    #[test]
    fn rows_give_the_pid_and_remote_address() {
        let r = [5, 0, 0, word([93, 184, 216, 34]), 0, 42];
        let (_, pid, ip) = row4(&r).unwrap();
        assert_eq!((pid, ip.to_string()), (42, "93.184.216.34".to_string()));
        assert!(row4(&[2, 0, 0, 0, 0, 42]).is_none(), "only open connections");

        let mut r = [0u32; 14];
        r[8] = word([0, 0, 0xFF, 0xFF]);
        r[9] = word([10, 0, 0, 1]);
        r[12] = 5;
        r[13] = 7;
        let (_, pid, ip) = row6(&r).unwrap();
        assert_eq!((pid, ip.to_string()), (7, "10.0.0.1".to_string()));
    }

    #[test]
    fn the_internet_comes_first() {
        let mut v: Vec<IpAddr> = ["127.0.0.1", "192.168.1.4", "8.8.8.8"].iter().map(|s| s.parse().unwrap()).collect();
        v.sort_by_key(nearness);
        assert_eq!(v[0].to_string(), "8.8.8.8");
        assert_eq!(v[2].to_string(), "127.0.0.1");
    }

    #[test]
    fn what_each_process_moved_between_two_readings() {
        let row = |port: u32| Row::V4([5, 1, port, 2, 443]);
        let mut m = Moved::default();
        assert!(m.add_up(vec![(row(1), 7, (900, 100)), (row(2), 7, (0, 0))]).is_empty(), "nothing to compare with yet");
        let now = vec![(row(1), 7, (1000, 150)), (row(2), 7, (30, 0)), (row(3), 8, (5000, 5000)), (row(4), 9, (0, 0))];
        assert_eq!(m.add_up(now), HashMap::from([(7, 180)]), "a connection counts from when it was first seen");
        // One closed, and another now uses the same ports with a lower count.
        assert_eq!(m.add_up(vec![(row(1), 7, (10, 10)), (row(3), 8, (5000, 5001))]), HashMap::from([(8, 1)]));
        assert_eq!(m.before.len(), 2, "closed connections are forgotten");
        m.add_up(vec![(row(5), 1, (0, 0))]);
        assert_eq!(m.add_up(vec![(row(5), 1, (u64::MAX, u64::MAX))])[&1], u64::MAX, "no overflow");
    }

    /// The real tables, read every ten seconds for as long as the app runs.
    #[test]
    fn reading_what_moved_is_quick() {
        let mut m = Moved::default();
        let t = std::time::Instant::now();
        for _ in 0..5 {
            m.read();
        }
        assert!(t.elapsed().as_millis() < 2500, "{:?}", t.elapsed());
    }

    #[test]
    fn addresses_of_a_stuck_lookup_may_be_asked_again() {
        let mut n = Net::default();
        let (hold, wait) = channel::<()>();
        let mut w = Worker::new("test", STUCK_SECS);
        w.spawn(64 * 1024, move |p| {
            p.begin();
            let _ = wait.recv();
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        n.worker = Some(w);
        n.ask = Some(channel().0);
        let ip = |d| IpAddr::from([192, 0, 2, d]);
        lock(&n.names).extend([(ip(1), Some("known.example".to_string())), (ip(2), None)]);
        for _ in 0..2 * STUCK_SECS + 5 {
            n.check(std::time::Duration::from_secs(1));
        }
        assert!(n.ask.is_none());
        assert_eq!(lock(&n.names).keys().copied().collect::<Vec<_>>(), [ip(1)]);
        drop(hold);
    }
}
