//! Network bytes sent and received per process, from the kernel's own TCP/IP events
//! (`Microsoft-Windows-Kernel-Network`, one event per TCP/UDP send or receive with the owning
//! PID and size). No process is opened (anticheat rule, ADR 0004).
//!
//! The session exists only while the network columns of the Processes tab are on screen, asks
//! ETW for the eight data events only, and adds the bytes up on the consumer thread: the
//! collector swaps one small map per reading. Traffic of this machine with itself (loopback, or
//! the same address on both ends) is not network usage and is left out.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Diagnostics::Etw::{
    CONTROLTRACE_HANDLE, EVENT_RECORD, EVENT_TRACE_LOGFILEW, TRACE_LEVEL_INFORMATION,
};
use windows::core::GUID;

use super::etw;
use crate::win::wide;

/// Microsoft-Windows-Kernel-Network.
const KERNEL_NETWORK: GUID = GUID::from_u128(0x7DD42A49_5329_4832_8DFD_43D979153A88);
/// Data events: TCP sent/received over IPv4 and IPv6, then the same for UDP.
const TCP4_SENT: u16 = 10;
const TCP4_RECEIVED: u16 = 11;
const TCP6_SENT: u16 = 26;
const TCP6_RECEIVED: u16 = 27;
const UDP4_SENT: u16 = 42;
const UDP4_RECEIVED: u16 = 43;
const UDP6_SENT: u16 = 58;
const UDP6_RECEIVED: u16 = 59;
const DATA_EVENTS: [u16; 8] = [
    TCP4_SENT,
    TCP4_RECEIVED,
    TCP6_SENT,
    TCP6_RECEIVED,
    UDP4_SENT,
    UDP4_RECEIVED,
    UDP6_SENT,
    UDP6_RECEIVED,
];
/// How often ETW delivers buffers that are not full. An explicit flush does not help: the
/// consumer still gets them at the next period.
const FLUSH_MS: u32 = 250;
/// Shortest span a rate is computed over (a buffer delivered right after the session started).
const MIN_SPAN: Duration = Duration::from_millis(100);

/// Bytes of one process: `[received, sent]`.
pub(super) type Bytes = [u64; 2];

/// What the consumer delivered and the collector did not read yet.
#[derive(Default)]
struct Counted {
    bytes: HashMap<u32, Bytes>,
    /// Last buffer delivery: the events are complete up to about this instant.
    until: Option<Instant>,
}

#[derive(Default)]
struct Shared {
    counted: Mutex<Counted>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Counted> {
        self.counted.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Counted {
    fn add(&mut self, (pid, bytes): Run) {
        if bytes != [0, 0] {
            let e = self.bytes.entry(pid).or_default();
            e[0] = e[0].saturating_add(bytes[0]);
            e[1] = e[1].saturating_add(bytes[1]);
        }
    }
}

/// Consecutive events of one PID.
type Run = (u32, Bytes);

thread_local! {
    /// Bytes of the current run of events of one PID (a transfer is thousands of them in a
    /// row): the shared map is locked once per run, not per event. Consumer thread only.
    static RUN: Cell<Run> = const { Cell::new((0, [0, 0])) };
}

/// End of a buffer: the pending run and the delivery time.
fn end_buffer(shared: &Shared) {
    let run = RUN.replace((0, [0, 0]));
    let mut c = shared.lock();
    c.add(run);
    c.until = Some(Instant::now());
}

/// PID and bytes of a data event, or `None` for other events, short payloads and local traffic.
///
/// Layout (manifest, version 0): `PID u32, size u32, daddr, saddr` with 4-byte addresses over
/// IPv4 and 16-byte ones over IPv6.
fn parse(id: u16, d: &[u8]) -> Option<(u32, Bytes)> {
    let (v6, sent) = match id {
        TCP4_SENT | UDP4_SENT => (false, true),
        TCP4_RECEIVED | UDP4_RECEIVED => (false, false),
        TCP6_SENT | UDP6_SENT => (true, true),
        TCP6_RECEIVED | UDP6_RECEIVED => (true, false),
        _ => return None,
    };
    let word = |o: usize| Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?));
    let (pid, size) = (word(0)?, u64::from(word(4)?));
    let len = if v6 { 16 } else { 4 };
    let (a, b) = d.get(8..8 + 2 * len)?.split_at(len);
    if a == b || is_loopback(a) || is_loopback(b) {
        return None;
    }
    Some((pid, if sent { [0, size] } else { [size, 0] }))
}

/// `127.0.0.0/8`, `::1` or `::ffff:127.0.0.0/104`, in network byte order.
fn is_loopback(addr: &[u8]) -> bool {
    const V4_MAPPED: [u8; 12] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF];
    match addr {
        [first, _, _, _] => *first == 127,
        [head @ .., 1] if head.iter().all(|&b| b == 0) => true,
        _ => addr
            .strip_prefix(&V4_MAPPED)
            .is_some_and(|v4| v4.first() == Some(&127)),
    }
}

unsafe extern "system" fn on_event(r: *mut EVENT_RECORD) {
    if r.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: ETW passes a valid record during the callback.
        let r = unsafe { &*r };
        if r.UserContext.is_null()
            || r.UserData.is_null()
            || r.EventHeader.ProviderId != KERNEL_NETWORK
        {
            return;
        }
        // SAFETY: `UserContext` = the `Shared` the consumer thread keeps alive (`etw::consume`).
        let shared = unsafe { &*r.UserContext.cast::<Shared>() };
        // SAFETY: event payload with the given size, valid during the callback.
        let data = unsafe {
            std::slice::from_raw_parts(r.UserData.cast::<u8>(), usize::from(r.UserDataLength))
        };
        let Some((pid, bytes)) = parse(r.EventHeader.EventDescriptor.Id, data) else {
            return;
        };
        let (run_pid, run) = RUN.get();
        if run_pid == pid {
            RUN.set((
                pid,
                [
                    run[0].saturating_add(bytes[0]),
                    run[1].saturating_add(bytes[1]),
                ],
            ));
        } else {
            let done = RUN.replace((pid, bytes));
            if done.1 != [0, 0] {
                shared.lock().add(done);
            }
        }
    }));
}

/// After the events of each delivered buffer. Returns TRUE to keep processing.
unsafe extern "system" fn on_buffer(log: *mut EVENT_TRACE_LOGFILEW) -> u32 {
    if log.is_null() {
        return 1;
    }
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: ETW passes the consumer's own `EVENT_TRACE_LOGFILEW`, valid during the call.
        let ctx = unsafe { (*log).Context };
        if !ctx.is_null() {
            // SAFETY: `Context` = the same `Shared` as in `on_event`.
            end_buffer(unsafe { &*ctx.cast::<Shared>() });
        }
    }));
    1
}

/// Name of the session of this Windows session (one wintop per session).
fn session_name() -> Result<Vec<u16>, String> {
    let sid = crate::win::session_id().map_err(|e| format!("session id: {}", e.message()))?;
    Ok(wide(&format!("wintop-net-s{sid}")))
}

/// Stops a session left behind by a wintop that was killed with the columns on screen. Only for
/// the single TUI instance: `--check` may run beside a TUI whose session is in use.
pub fn stop_leftover() {
    if let Ok(name) = session_name() {
        let _ = etw::stop_by_name(&name);
    }
}

/// The running session. Stopped (and its consumer joined) on `Drop`.
pub(super) struct NetTrace {
    handle: CONTROLTRACE_HANDLE,
    name: Vec<u16>,
    shared: Arc<Shared>,
    consumer: Option<JoinHandle<()>>,
    /// End of the span the last reading covered (first: when the provider was enabled).
    since: Instant,
}

impl NetTrace {
    pub(super) fn start() -> Result<Self, String> {
        Self::start_named(session_name()?)
    }

    fn start_named(name: Vec<u16>) -> Result<Self, String> {
        // Up to 4 MB of kernel buffers for a multi-gigabit transfer; ETW allocates them as
        // they are needed.
        let handle = etw::start_trace(&name, FLUSH_MS, 32, 128)?;
        // Built first: if anything below fails, `Drop` stops the session.
        let mut s = Self {
            handle,
            name,
            shared: Arc::default(),
            consumer: None,
            since: Instant::now(),
        };
        s.consumer = Some(etw::consume(
            "etw-net", &s.name, &s.shared, on_event, on_buffer, end_buffer,
        )?);
        let level = TRACE_LEVEL_INFORMATION as u8;
        let mut e = etw::enable_provider(handle, &KERNEL_NETWORK, None, level, &DATA_EVENTS);
        if e != ERROR_SUCCESS {
            // This Windows refuses the event-ID filter: `parse` drops the other events.
            e = etw::enable_provider(handle, &KERNEL_NETWORK, None, level, &[]);
        }
        if e != ERROR_SUCCESS {
            return Err(format!(
                "enable Kernel-Network provider: {}",
                windows::core::Error::from_hresult(e.to_hresult()).message()
            ));
        }
        s.since = Instant::now();
        Ok(s)
    }

    /// The session is still delivering (`false`: another program stopped it).
    pub(super) fn alive(&self) -> bool {
        self.consumer.as_ref().is_some_and(|c| !c.is_finished())
    }

    /// Moves the bytes counted since the last call into `out` (cleared first) and returns the
    /// seconds they cover: from delivery to delivery, not from call to call, so events still in
    /// ETW's buffers do not make a steady transfer look uneven.
    pub(super) fn read(&mut self, out: &mut HashMap<u32, Bytes>) -> f64 {
        out.clear();
        let until = {
            let mut c = self.shared.lock();
            std::mem::swap(out, &mut c.bytes);
            c.until.take()
        };
        // Nothing delivered: no traffic at all until now.
        let until = until.unwrap_or_else(Instant::now).max(self.since);
        let span = until.duration_since(self.since).max(MIN_SPAN);
        self.since = until;
        span.as_secs_f64()
    }
}

impl Drop for NetTrace {
    fn drop(&mut self) {
        etw::stop_trace(self.handle, &self.name);
        if let Some(c) = self.consumer.take() {
            let _ = c.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(pid: u32, size: u32, daddr: &[u8], saddr: &[u8]) -> Vec<u8> {
        let mut d = pid.to_le_bytes().to_vec();
        d.extend(size.to_le_bytes());
        d.extend(daddr);
        d.extend(saddr);
        // Ports, sequence number and connection id: not read.
        d.extend([0; 12]);
        d
    }

    const LAN: [u8; 4] = [192, 0, 2, 10];
    const WAN: [u8; 4] = [198, 51, 100, 7];

    #[test]
    fn data_events_give_pid_direction_and_size() {
        let d = event(42, 1460, &WAN, &LAN);
        for id in [TCP4_SENT, UDP4_SENT] {
            assert_eq!(parse(id, &d), Some((42, [0, 1460])));
        }
        for id in [TCP4_RECEIVED, UDP4_RECEIVED] {
            assert_eq!(parse(id, &d), Some((42, [1460, 0])));
        }
        let (mut a, mut b) = ([0x20u8; 16], [0x20u8; 16]);
        (a[15], b[15]) = (1, 2);
        let d6 = event(7, 99, &a, &b);
        for id in [TCP6_SENT, UDP6_SENT] {
            assert_eq!(parse(id, &d6), Some((7, [0, 99])));
        }
        for id in [TCP6_RECEIVED, UDP6_RECEIVED] {
            assert_eq!(parse(id, &d6), Some((7, [99, 0])));
        }
        // Another event (12 = connect), and payloads cut before the end of the addresses.
        assert_eq!(parse(12, &d), None);
        assert_eq!(parse(TCP4_SENT, &d[..15]), None);
        assert_eq!(parse(TCP6_SENT, &d6[..39]), None);
    }

    #[test]
    fn local_traffic_is_not_network_usage() {
        let v4 = |a: [u8; 4], b: [u8; 4]| parse(TCP4_SENT, &event(1, 10, &a, &b));
        assert_eq!(v4([127, 0, 0, 1], [127, 0, 0, 1]), None);
        assert_eq!(v4([127, 0, 0, 2], LAN), None);
        assert_eq!(v4(LAN, LAN), None);
        assert!(v4(LAN, WAN).is_some());
        let mut one = [0u8; 16];
        one[15] = 1;
        let mut mapped = [0u8; 16];
        mapped[10..].copy_from_slice(&[0xFF, 0xFF, 127, 0, 0, 1]);
        let other = [0x20u8; 16];
        for a in [one, mapped] {
            assert_eq!(parse(TCP6_RECEIVED, &event(1, 10, &a, &other)), None);
            assert_eq!(parse(TCP6_RECEIVED, &event(1, 10, &other, &a)), None);
        }
    }

    /// One event per packet: reading it never touches the heap.
    #[test]
    fn parse_does_not_allocate() {
        let d = event(42, 1460, &WAN, &LAN);
        let (r, n) = crate::alloc_count::allocations(|| parse(TCP4_RECEIVED, &d));
        assert_eq!((r, n), (Some((42, [1460, 0])), 0));
    }

    /// Any payload gives `None` or the bytes in one direction, without panicking.
    #[test]
    fn fuzz_kernel_network_events() {
        let seeds = [
            event(4, 1460, &WAN, &LAN),
            event(4, 1460, &[0x20; 16], &[0x21; 16]),
        ];
        crate::fuzz::run("kernel_network_events", &seeds, 64, |_, b| {
            for id in DATA_EVENTS.into_iter().chain([0, 12, u16::MAX]) {
                if let Some((_, [received, sent])) = parse(id, b) {
                    assert!(DATA_EVENTS.contains(&id));
                    assert!(received == 0 || sent == 0);
                    assert!(received <= u64::from(u32::MAX) && sent <= u64::from(u32::MAX));
                }
            }
        });
    }

    /// A session stopped from outside is noticed (the columns turn red instead of showing 0).
    #[test]
    #[ignore = "needs an elevated terminal"]
    fn stopped_session_is_not_alive() {
        let name = wide("wintop-net-stop-test");
        let t = NetTrace::start_named(name.clone()).expect("session (elevated?)");
        assert!(t.alive());
        assert_eq!(etw::stop_by_name(&name), ERROR_SUCCESS);
        let start = Instant::now();
        while t.alive() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!t.alive());
    }

    /// Known load on the real session: UDP datagrams sent by this process to an address outside
    /// the machine are counted, exactly, for its PID; the ones to loopback are not.
    #[test]
    #[ignore = "needs an elevated terminal and a network route"]
    fn known_udp_traffic() {
        const N: u64 = 500;
        const SIZE: u64 = 1000;
        let s = std::net::UdpSocket::bind("0.0.0.0:0").expect("bind");
        let l = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind loopback");
        let mut t = NetTrace::start_named(wide("wintop-net-test")).expect("session (elevated?)");
        let mut m = HashMap::new();
        let data = [0u8; SIZE as usize];
        // Windows logs no event for the datagram that opens a path to a new destination: send
        // it before the count.
        s.send_to(&data, "192.0.2.1:9").expect("send");
        std::thread::sleep(Duration::from_millis(3 * u64::from(FLUSH_MS)));
        t.read(&mut m);
        for _ in 0..N {
            // TEST-NET-1 (RFC 5737), discard port: goes out and nobody answers.
            s.send_to(&data, "192.0.2.1:9").expect("send");
            l.send_to(&data, l.local_addr().expect("address"))
                .expect("send to loopback");
        }
        // Every delivery for a while after the last datagram: none lost, none counted twice.
        let (mut total, mut secs) = ([0, 0], 0.0);
        for i in 0..8 {
            std::thread::sleep(Duration::from_millis(FLUSH_MS.into()));
            secs += t.read(&mut m);
            let [received, sent] = m.get(&std::process::id()).copied().unwrap_or_default();
            println!("reading {i}: {sent} bytes sent, {received} received");
            total = [total[0] + received, total[1] + sent];
        }
        assert_eq!(total, [0, N * SIZE]);
        assert!((1.5..2.6).contains(&secs), "{secs}");
    }
}
