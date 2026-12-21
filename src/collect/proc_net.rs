//! Per-process TCP and UDP socket table collector (`GetExtendedTcpTable` / `GetExtendedUdpTable`).
//!
//! Reads system-wide `OWNER_PID` tables for IPv4 and IPv6 without opening any process handles
//! (anticheat-safe, ADR 0004). Binary table layouts are parsed with bounds-checked pure Rust
//! helpers so they can be unit-tested and fuzzed under Miri.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_NOT_SUPPORTED, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
    MIB_UDP6ROW_OWNER_PID, MIB_UDPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
};

const AF_INET: u32 = 2;
const AF_INET6: u32 = 23;
const MAX_TABLE_BYTES: usize = 16 << 20;
const MAX_CONNS_PER_PID: usize = 256;

const TCP4_ROW: usize = 24;
const TCP6_ROW: usize = 56;
const UDP4_ROW: usize = 12;
const UDP6_ROW: usize = 28;

// Verify Windows MIB row sizes at compile time so byte offsets cannot drift.
const _: () = {
    assert!(size_of::<MIB_TCPROW_OWNER_PID>() == TCP4_ROW);
    assert!(size_of::<MIB_TCP6ROW_OWNER_PID>() == TCP6_ROW);
    assert!(size_of::<MIB_UDPROW_OWNER_PID>() == UDP4_ROW);
    assert!(size_of::<MIB_UDP6ROW_OWNER_PID>() == UDP6_ROW);
};

/// Socket protocol and address family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnProto {
    Tcp4,
    Tcp6,
    Udp4,
    Udp6,
}

impl ConnProto {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tcp4 => "TCP",
            Self::Tcp6 => "TCP6",
            Self::Udp4 => "UDP",
            Self::Udp6 => "UDP6",
        }
    }

    pub const fn is_tcp(self) -> bool {
        matches!(self, Self::Tcp4 | Self::Tcp6)
    }
}

/// One TCP connection or UDP binding owned by a process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcConn {
    pub proto: ConnProto,
    pub local_addr: IpAddr,
    pub local_port: u16,
    pub remote_addr: Option<IpAddr>,
    pub remote_port: u16,
    pub state: Option<&'static str>,
}

impl ProcConn {
    /// Formats an IP + port endpoint (`1.2.3.4:443` or `[::1]:443`).
    pub fn fmt_addr(addr: IpAddr, port: u16) -> String {
        match addr {
            IpAddr::V4(v4) => format!("{v4}:{port}"),
            IpAddr::V6(v6) => format!("[{v6}]:{port}"),
        }
    }

    /// Sort priority for display: ESTABLISHED first, then other active TCP, then LISTEN, then UDP.
    fn sort_key(&self) -> (u8, u16, u16) {
        let rank = match self.state {
            Some("ESTABLISHED") => 0,
            Some("SYN_SENT" | "SYN_RCVD" | "CLOSE_WAIT" | "FIN_WAIT1" | "FIN_WAIT2") => 1,
            Some("LISTEN") => 2,
            Some(_) => 3,
            None => 4,
        };
        (rank, self.local_port, self.remote_port)
    }
}

fn tcp_state_name(state: u32) -> &'static str {
    match state {
        1 => "CLOSED",
        2 => "LISTEN",
        3 => "SYN_SENT",
        4 => "SYN_RCVD",
        5 => "ESTABLISHED",
        6 => "FIN_WAIT1",
        7 => "FIN_WAIT2",
        8 => "CLOSE_WAIT",
        9 => "CLOSING",
        10 => "LAST_ACK",
        11 => "TIME_WAIT",
        12 => "DELETE_TCB",
        _ => "UNKNOWN",
    }
}

fn le_u32(slice: &[u8]) -> u32 {
    u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]])
}

/// Windows stores MIB ports in network byte order inside the low 16 bits of a `DWORD`.
fn mib_port(slice: &[u8]) -> u16 {
    u16::from_be_bytes([slice[0], slice[1]])
}

fn row_count(buf: &[u8], row_size: usize) -> usize {
    if buf.len() < 4 || row_size == 0 {
        return 0;
    }
    let declared = le_u32(&buf[..4]) as usize;
    let avail = (buf.len() - 4) / row_size;
    declared.min(avail)
}

pub(crate) fn parse_tcp4_table(buf: &[u8], mut emit: impl FnMut(u32, ProcConn)) {
    let n = row_count(buf, TCP4_ROW);
    for i in 0..n {
        let r = &buf[4 + i * TCP4_ROW..4 + (i + 1) * TCP4_ROW];
        let state_raw = le_u32(&r[0..4]);
        let local = IpAddr::V4(Ipv4Addr::new(r[4], r[5], r[6], r[7]));
        let local_port = mib_port(&r[8..10]);
        let listen = state_raw == 2;
        let remote = (!listen).then(|| IpAddr::V4(Ipv4Addr::new(r[12], r[13], r[14], r[15])));
        let remote_port = if listen { 0 } else { mib_port(&r[16..18]) };
        let pid = le_u32(&r[20..24]);
        emit(
            pid,
            ProcConn {
                proto: ConnProto::Tcp4,
                local_addr: local,
                local_port,
                remote_addr: remote,
                remote_port,
                state: Some(tcp_state_name(state_raw)),
            },
        );
    }
}

pub(crate) fn parse_tcp6_table(buf: &[u8], mut emit: impl FnMut(u32, ProcConn)) {
    let n = row_count(buf, TCP6_ROW);
    for i in 0..n {
        let r = &buf[4 + i * TCP6_ROW..4 + (i + 1) * TCP6_ROW];
        let mut la = [0u8; 16];
        la.copy_from_slice(&r[0..16]);
        let local = IpAddr::V6(Ipv6Addr::from(la));
        let local_port = mib_port(&r[20..22]);
        let state_raw = le_u32(&r[48..52]);
        let listen = state_raw == 2;
        let remote = (!listen).then(|| {
            let mut ra = [0u8; 16];
            ra.copy_from_slice(&r[24..40]);
            IpAddr::V6(Ipv6Addr::from(ra))
        });
        let remote_port = if listen { 0 } else { mib_port(&r[44..46]) };
        let pid = le_u32(&r[52..56]);
        emit(
            pid,
            ProcConn {
                proto: ConnProto::Tcp6,
                local_addr: local,
                local_port,
                remote_addr: remote,
                remote_port,
                state: Some(tcp_state_name(state_raw)),
            },
        );
    }
}

pub(crate) fn parse_udp4_table(buf: &[u8], mut emit: impl FnMut(u32, ProcConn)) {
    let n = row_count(buf, UDP4_ROW);
    for i in 0..n {
        let r = &buf[4 + i * UDP4_ROW..4 + (i + 1) * UDP4_ROW];
        let local = IpAddr::V4(Ipv4Addr::new(r[0], r[1], r[2], r[3]));
        let local_port = mib_port(&r[4..6]);
        let pid = le_u32(&r[8..12]);
        emit(
            pid,
            ProcConn {
                proto: ConnProto::Udp4,
                local_addr: local,
                local_port,
                remote_addr: None,
                remote_port: 0,
                state: None,
            },
        );
    }
}

pub(crate) fn parse_udp6_table(buf: &[u8], mut emit: impl FnMut(u32, ProcConn)) {
    let n = row_count(buf, UDP6_ROW);
    for i in 0..n {
        let r = &buf[4 + i * UDP6_ROW..4 + (i + 1) * UDP6_ROW];
        let mut la = [0u8; 16];
        la.copy_from_slice(&r[0..16]);
        let local = IpAddr::V6(Ipv6Addr::from(la));
        let local_port = mib_port(&r[20..22]);
        let pid = le_u32(&r[24..28]);
        emit(
            pid,
            ProcConn {
                proto: ConnProto::Udp6,
                local_addr: local,
                local_port,
                remote_addr: None,
                remote_port: 0,
                state: None,
            },
        );
    }
}

/// A system without an IPv6 stack answers the IPv6 tables with `ERROR_NOT_SUPPORTED`: that is
/// an empty table, not a failure.
fn ipv6_absent(af: u32, rc: u32) -> bool {
    af == AF_INET6 && rc == ERROR_NOT_SUPPORTED.0
}

/// One of the four `OWNER_PID` tables.
#[derive(Clone, Copy)]
enum Table {
    Tcp4,
    Tcp6,
    Udp4,
    Udp6,
}

impl Table {
    const ALL: [Self; 4] = [Self::Tcp4, Self::Tcp6, Self::Udp4, Self::Udp6];

    const fn af(self) -> u32 {
        match self {
            Self::Tcp4 | Self::Udp4 => AF_INET,
            Self::Tcp6 | Self::Udp6 => AF_INET6,
        }
    }

    /// Row size and offset of `dwOwningPid` in a row.
    const fn layout(self) -> (usize, usize) {
        match self {
            Self::Tcp4 => (TCP4_ROW, 20),
            Self::Tcp6 => (TCP6_ROW, 52),
            Self::Udp4 => (UDP4_ROW, 8),
            Self::Udp6 => (UDP6_ROW, 24),
        }
    }

    fn api(self) -> &'static str {
        match self {
            Self::Tcp4 | Self::Tcp6 => "GetExtendedTcpTable",
            Self::Udp4 | Self::Udp6 => "GetExtendedUdpTable",
        }
    }

    /// One call with `size` bytes at `buf`.
    fn call(self, buf: &mut [u8], size: &mut u32) -> u32 {
        let af = self.af();
        let ptr = Some(buf.as_mut_ptr().cast());
        match self {
            // SAFETY: `buf` has `*size` writable bytes; the API bounds its writes by `size`.
            Self::Tcp4 | Self::Tcp6 => unsafe {
                GetExtendedTcpTable(ptr, size, false, af, TCP_TABLE_OWNER_PID_ALL, 0)
            },
            // SAFETY: as above.
            Self::Udp4 | Self::Udp6 => unsafe {
                GetExtendedUdpTable(ptr, size, false, af, UDP_TABLE_OWNER_PID, 0)
            },
        }
    }

    /// Reads the table into `buf`, reusing its capacity: a buffer sized by an earlier read is
    /// filled in one call; an empty or too small one learns the size from the failed call.
    fn read_into(self, buf: &mut Vec<u8>) -> Result<(), String> {
        let (api, af) = (self.api(), self.af());
        buf.resize(buf.capacity().clamp(4, MAX_TABLE_BYTES), 0);
        for _ in 0..5 {
            let mut size = buf.len() as u32;
            let rc = self.call(buf, &mut size);
            if ipv6_absent(af, rc) {
                // A table with `dwNumEntries` = 0.
                buf.clear();
                buf.extend_from_slice(&0u32.to_le_bytes());
                return Ok(());
            }
            if rc == NO_ERROR.0 {
                buf.truncate((size as usize).min(buf.len()));
                return Ok(());
            }
            if rc != ERROR_INSUFFICIENT_BUFFER.0 {
                return Err(format!("{api}({af}): error {rc}"));
            }
            if (size as usize) > MAX_TABLE_BYTES {
                return Err(format!("{api}({af}): table exceeds limit"));
            }
            buf.resize((size as usize).clamp(4, MAX_TABLE_BYTES), 0);
        }
        Err(format!("{api}({af}): table kept growing"))
    }

    fn parse(self, buf: &[u8], emit: impl FnMut(u32, ProcConn)) {
        match self {
            Self::Tcp4 => parse_tcp4_table(buf, emit),
            Self::Tcp6 => parse_tcp6_table(buf, emit),
            Self::Udp4 => parse_udp4_table(buf, emit),
            Self::Udp6 => parse_udp6_table(buf, emit),
        }
    }
}

/// Adds one to `counts[pid]` per row, reading only the owner PID of each row.
fn count_table_pids(buf: &[u8], (row, pid_off): (usize, usize), counts: &mut HashMap<u32, u32>) {
    for i in 0..row_count(buf, row) {
        let at = 4 + i * row + pid_off;
        let e = counts.entry(le_u32(&buf[at..at + 4])).or_insert(0);
        *e = e.saturating_add(1);
    }
}

/// Counts active TCP + UDP sockets per PID across IPv4 and IPv6 (zero process handles) into
/// `counts`, with `buf` as the reused table buffer.
///
/// A table that cannot be read fails the whole count: a partial count would show a wrong
/// number with no sign of the gap. A missing IPv6 stack is an empty table (`ipv6_absent`).
pub fn connection_counts(buf: &mut Vec<u8>, counts: &mut HashMap<u32, u32>) -> Result<(), String> {
    counts.clear();
    for t in Table::ALL {
        t.read_into(buf)?;
        count_table_pids(buf, t.layout(), counts);
    }
    Ok(())
}

/// Lists TCP and UDP sockets owned by `pid` (sorted: ESTABLISHED, active TCP, LISTEN, UDP;
/// capped at `MAX_CONNS_PER_PID`). Never opens a process handle.
pub fn connections_for_pid(pid: u32) -> Result<Vec<ProcConn>, String> {
    let mut out = Vec::new();
    let mut buf = Vec::new();
    // Same rule as `connection_counts`: an unreadable table fails the list instead of hiding
    // part of it.
    for t in Table::ALL {
        t.read_into(&mut buf)?;
        t.parse(&buf, |owner, conn| {
            if owner == pid && out.len() < MAX_CONNS_PER_PID {
                out.push(conn);
            }
        });
    }
    out.sort_by_key(ProcConn::sort_key);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn be_port_dw(port: u16) -> [u8; 4] {
        let b = port.to_be_bytes();
        [b[0], b[1], 0, 0]
    }

    type Tcp4Row = (u32, [u8; 4], u16, [u8; 4], u16, u32);
    type Tcp6Row = (u32, [u8; 16], u16, [u8; 16], u16, u32);

    fn tcp4_table(rows: &[Tcp4Row]) -> Vec<u8> {
        let mut b = (rows.len() as u32).to_le_bytes().to_vec();
        for &(st, la, lp, ra, rp, pid) in rows {
            b.extend(st.to_le_bytes());
            b.extend(la);
            b.extend(be_port_dw(lp));
            b.extend(ra);
            b.extend(be_port_dw(rp));
            b.extend(pid.to_le_bytes());
        }
        b
    }

    fn tcp6_table(rows: &[Tcp6Row]) -> Vec<u8> {
        let mut b = (rows.len() as u32).to_le_bytes().to_vec();
        for &(st, la, lp, ra, rp, pid) in rows {
            b.extend(la);
            b.extend(0u32.to_le_bytes());
            b.extend(be_port_dw(lp));
            b.extend(ra);
            b.extend(0u32.to_le_bytes());
            b.extend(be_port_dw(rp));
            b.extend(st.to_le_bytes());
            b.extend(pid.to_le_bytes());
        }
        b
    }

    fn udp4_table(rows: &[([u8; 4], u16, u32)]) -> Vec<u8> {
        let mut b = (rows.len() as u32).to_le_bytes().to_vec();
        for &(la, lp, pid) in rows {
            b.extend(la);
            b.extend(be_port_dw(lp));
            b.extend(pid.to_le_bytes());
        }
        b
    }

    fn udp6_table(rows: &[([u8; 16], u16, u32)]) -> Vec<u8> {
        let mut b = (rows.len() as u32).to_le_bytes().to_vec();
        for &(la, lp, pid) in rows {
            b.extend(la);
            b.extend(0u32.to_le_bytes());
            b.extend(be_port_dw(lp));
            b.extend(pid.to_le_bytes());
        }
        b
    }

    #[test]
    fn parses_tcp4_tcp6_udp4_udp6_tables_and_sorts_endpoints() {
        let t4 = tcp4_table(&[
            (2, [0, 0, 0, 0], 8080, [0, 0, 0, 0], 9999, 42), // LISTEN: remote port cleared
            (5, [192, 168, 1, 10], 54120, [140, 82, 113, 4], 443, 42), // ESTABLISHED
        ]);
        let mut out = Vec::new();
        parse_tcp4_table(&t4, |pid, c| {
            if pid == 42 {
                out.push(c);
            }
        });
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].state, Some("LISTEN"));
        assert_eq!(out[0].remote_addr, None);
        assert_eq!(out[0].remote_port, 0);
        assert_eq!(out[1].state, Some("ESTABLISHED"));
        assert_eq!(out[1].local_port, 54120);
        assert_eq!(out[1].remote_port, 443);

        let mut lo6 = [0u8; 16];
        lo6[15] = 1;
        let t6 = tcp6_table(&[(5, lo6, 51000, lo6, 8443, 42)]);
        parse_tcp6_table(&t6, |pid, c| {
            if pid == 42 {
                out.push(c);
            }
        });
        let u4 = udp4_table(&[([0, 0, 0, 0], 5353, 42)]);
        parse_udp4_table(&u4, |pid, c| {
            if pid == 42 {
                out.push(c);
            }
        });
        let u6 = udp6_table(&[(lo6, 5353, 42)]);
        parse_udp6_table(&u6, |pid, c| {
            if pid == 42 {
                out.push(c);
            }
        });
        assert_eq!(out.len(), 5);
        out.sort_by_key(ProcConn::sort_key);
        assert_eq!(out[0].state, Some("ESTABLISHED"));
        assert_eq!(out[1].state, Some("ESTABLISHED"));
        assert_eq!(out[2].state, Some("LISTEN"));
        assert_eq!(out[3].state, None);
        assert_eq!(out[4].state, None);
        assert_eq!(
            ProcConn::fmt_addr(IpAddr::V6(Ipv6Addr::LOCALHOST), 443),
            "[::1]:443"
        );
    }

    #[cfg(not(miri))]
    #[test]
    fn live_socket_tables_see_own_tcp_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("local_addr").port();
        let pid = std::process::id();

        let (mut buf, mut counts) = (Vec::new(), HashMap::new());
        connection_counts(&mut buf, &mut counts).expect("connection_counts");
        assert!(
            counts.get(&pid).copied().unwrap_or(0) >= 1,
            "connection_counts did not see own listener on port {port}"
        );
        // Second count reusing the sized buffers.
        connection_counts(&mut buf, &mut counts).expect("second count");
        assert!(
            counts.get(&pid).copied().unwrap_or(0) >= 1,
            "connection_counts did not see own listener on port {port}"
        );

        let conns = connections_for_pid(pid).expect("connections_for_pid");
        assert!(
            conns.iter().any(|c| {
                c.proto == ConnProto::Tcp4
                    && c.local_addr == IpAddr::V4(Ipv4Addr::LOCALHOST)
                    && c.local_port == port
                    && c.state == Some("LISTEN")
            }),
            "connections_for_pid did not include 127.0.0.1:{port} LISTEN (got {conns:?})"
        );
        drop(listener);
    }

    #[test]
    fn fuzz_proc_net_tables() {
        let mut lo6 = [0u8; 16];
        lo6[15] = 1;
        let seeds = [
            tcp4_table(&[(5, [127, 0, 0, 1], 1234, [127, 0, 0, 1], 443, 10)]),
            tcp6_table(&[(2, lo6, 80, [0; 16], 0, 10)]),
            udp4_table(&[([0, 0, 0, 0], 53, 10)]),
            udp6_table(&[(lo6, 53, 10)]),
        ];
        crate::fuzz::run("proc_net_tables", &seeds, 1024, |_r, buf| {
            let mut n = 0usize;
            parse_tcp4_table(buf, |_, c| {
                assert!(c.proto == ConnProto::Tcp4 && c.state.is_some());
                n += 1;
            });
            parse_tcp6_table(buf, |_, c| {
                assert!(c.proto == ConnProto::Tcp6 && c.state.is_some());
                n += 1;
            });
            parse_udp4_table(buf, |_, c| {
                assert!(c.proto == ConnProto::Udp4 && c.state.is_none());
                n += 1;
            });
            parse_udp6_table(buf, |_, c| {
                assert!(c.proto == ConnProto::Udp6 && c.state.is_none());
                n += 1;
            });
            assert!(n <= buf.len());
            // The PID-only count agrees with the full parsers, table by table.
            for t in Table::ALL {
                let (mut fast, mut full) = (HashMap::new(), HashMap::<u32, u32>::new());
                count_table_pids(buf, t.layout(), &mut fast);
                t.parse(buf, |pid, _| *full.entry(pid).or_insert(0) += 1);
                assert_eq!(fast, full);
            }
        });
    }
}
