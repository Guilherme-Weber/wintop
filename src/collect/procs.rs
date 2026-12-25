//! Processos (aba Processos e colunas de RAM/CPU da aba GPU): uma chamada de
//! `NtQuerySystemInformation(SystemProcessInformation)`, sem abrir nenhum processo (nada de
//! handle no jogo, regra do anticheat) e sem elevação.
//!
//! - CPU % do sistema inteiro (como o Task Manager e o consumo do próprio wintop): Δ(kernel +
//!   user do processo) ÷ Δ(kernel + user do sistema, `GetSystemTimes`).
//! - Memória = working set privado (a coluna "Memory" do Task Manager); "commit" = bytes
//!   privados confirmados (`PagefileUsage`).
//! - I/O = bytes lidos e gravados por segundo (todo I/O do processo: disco, rede e dispositivos,
//!   como as colunas "I/O read/write bytes" do Task Manager).
//! - Um PID reaproveitado é reconhecido pelo instante de criação: não herda o tempo do antigo.
//!
//! O buffer é lido com limites (offsets do layout x64 de `SYSTEM_PROCESS_INFORMATION`, o mesmo
//! do `windows::Win32::System::WindowsProgramming`, onde parte dos campos é "Reserved").

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Instant;

use windows::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS, SystemProcessInformation,
};
use windows::Win32::Foundation::{
    FILETIME, STATUS_ACCESS_DENIED, STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_INFO_CLASS,
    STATUS_NOT_IMPLEMENTED,
};
use windows::Win32::System::Threading::GetSystemTimes;

use super::net_trace::{self, NetTrace};
use crate::model::{Metric, Missing, Proc, View, fail};
use crate::win::filetime;

/// `SystemFullProcessInformation` (not in the `windows` crate): same fixed header as class 5,
/// extended thread entries (`0x88` B each), followed by `SYSTEM_PROCESS_INFORMATION_EXTENSION`
/// (real disk counters, context switches, user SID, Store package name). Requires admin.
const SYSTEM_FULL_PROCESS_INFORMATION: SYSTEM_INFORMATION_CLASS = SYSTEM_INFORMATION_CLASS(148);

// Offsets in `SYSTEM_PROCESS_INFORMATION` (x64).
const NEXT: usize = 0x00;
const THREADS: usize = 0x04;
const WS_PRIVATE: usize = 0x08;
const HARD_FAULTS: usize = 0x10;
const CREATE_TIME: usize = 0x20;
const USER_TIME: usize = 0x28;
const KERNEL_TIME: usize = 0x30;
const NAME_LEN: usize = 0x38;
const NAME_PTR: usize = 0x40;
const BASE_PRIORITY: usize = 0x48;
const PID: usize = 0x50;
const PARENT: usize = 0x58;
const HANDLES: usize = 0x60;
const SESSION_ID: usize = 0x64;
const VIRTUAL_SIZE: usize = 0x78;
const PEAK_WS: usize = 0x88;
const PAGEFILE: usize = 0xB8;
const READ_BYTES: usize = 0xE8;
const WRITE_BYTES: usize = 0xF0;
/// Size of the fixed header (threads follow immediately).
const ENTRY: usize = 0x100;
/// Size of `SYSTEM_EXTENDED_THREAD_INFORMATION` (x64) in class 148.
const EXT_THREAD_SIZE: usize = 0x88;
// Offsets inside `SYSTEM_PROCESS_INFORMATION_EXTENSION` (x64, relative to the extension start).
const EXT_DISK_READ: usize = 0;
const EXT_DISK_WRITE: usize = 8;
const EXT_CTX_SWITCHES: usize = 40;
const EXT_USER_SID_OFF: usize = 52;
const EXT_PKG_OFF: usize = 56;
/// Minimum readable extension header (through `PackageFullNameOffset`).
const EXT_MIN: usize = 60;
/// Buffer cap (thousands of processes with hundreds of threads fit in a few MB).
const MAX_BUF: usize = 64 << 20;

/// One raw process entry before rate computation (owned copy of an `Entry`, for the tests).
#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Raw {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
    pub create: u64,
    /// User / kernel CPU time (100 ns units).
    pub user_time: u64,
    pub kernel_time: u64,
    /// Kernel + user, 100 ns.
    pub time: u64,
    pub threads: u32,
    pub handles: u32,
    pub mem: u64,
    pub commit: u64,
    pub peak_ws: u64,
    pub virtual_size: u64,
    pub hard_faults: u32,
    pub base_priority: i32,
    pub session_id: u32,
    pub read: u64,
    pub write: u64,
    /// Extension fields from class 148 (`None` when class 5 fallback is used).
    pub disk_read: Option<u64>,
    pub disk_write: Option<u64>,
    pub ctx_switches: Option<u64>,
    pub user_sid: Option<Vec<u8>>,
    pub package: Option<String>,
    /// Full NT image path (`\Device\HarddiskVolume3\...\app.exe`): class 148 puts the whole
    /// path in `ImageName`, class 5 only the file name (`None`).
    pub image: Option<String>,
}

/// Splits an `ImageName` into the file name and, when it is a path (class 148), the full path:
/// the name is what every identity and critical-process check compares.
fn split_image(name: String) -> (String, Option<String>) {
    match name.rsplit_once('\\') {
        Some((_, file)) if !file.is_empty() => (file.to_string(), Some(name)),
        _ => (name, None),
    }
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// Walks `SYSTEM_PROCESS_INFORMATION` entries (class 5).
#[cfg(test)]
pub(super) fn parse(b: &[u8], base: usize) -> Result<Vec<Raw>, String> {
    parse_with_ext(b, base, false)
}

/// Parses a validated binary Windows SID slice inside `ext` starting at `rel_off`.
fn read_sid(ext: &[u8], rel_off: usize) -> Option<&[u8]> {
    if rel_off == 0 {
        return None;
    }
    let head = ext.get(rel_off..rel_off.checked_add(8)?)?;
    let rev = head[0];
    let sub_count = usize::from(head[1]);
    if rev != 1 || sub_count > 15 {
        return None;
    }
    let total = 8usize.checked_add(sub_count.checked_mul(4)?)?;
    ext.get(rel_off..rel_off.checked_add(total)?)
}

/// The UTF-16LE bytes of a NUL-terminated string inside `ext` starting at `rel_off` (capped at
/// 512 units; `None` when empty).
fn read_utf16z(ext: &[u8], rel_off: usize) -> Option<&[u8]> {
    if rel_off == 0 {
        return None;
    }
    let slice = ext.get(rel_off..)?;
    let units = slice
        .as_chunks::<2>()
        .0
        .iter()
        .take(512)
        .take_while(|&&pair| u16::from_le_bytes(pair) != 0)
        .count();
    (units > 0).then(|| &slice[..units * 2])
}

/// Decodes UTF-16LE bytes straight into a `String` (unpaired surrogates become U+FFFD).
fn decode_utf16le(raw: &[u8]) -> String {
    char::decode_utf16(
        raw.as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c)),
    )
    .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
    .collect()
}

/// Formats a validated binary Windows SID (`S-1-5-21-...`) in pure Rust (fallback when
/// `LookupAccountSidW` cannot map a SID, e.g. capability or deleted SIDs).
pub(super) fn format_sid(raw: &[u8]) -> Option<String> {
    if raw.len() < 8 {
        return None;
    }
    let rev = raw[0];
    let count = usize::from(raw[1]);
    if rev != 1 || count > 15 || raw.len() < 8 + count * 4 {
        return None;
    }
    let auth = (u64::from(raw[2]) << 40)
        | (u64::from(raw[3]) << 32)
        | (u64::from(raw[4]) << 24)
        | (u64::from(raw[5]) << 16)
        | (u64::from(raw[6]) << 8)
        | u64::from(raw[7]);
    let mut out = format!("S-{rev}-{auth}");
    for i in 0..count {
        let o = 8 + i * 4;
        let sub = u32::from_le_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3]]);
        out.push('-');
        out.push_str(&sub.to_string());
    }
    Some(out)
}

/// Resolves a validated binary Windows SID to `DOMAIN\Account` (or `Account` when domain is empty),
/// falling back to the textual SID string if the OS has no account mapping.
fn resolve_sid(raw: &[u8]) -> Arc<str> {
    use windows::Win32::Security::{LookupAccountSidW, PSID, SID_NAME_USE};
    use windows::core::{PCWSTR, PWSTR};

    if raw.len() >= 8 {
        let mut name_buf = [0u16; 256];
        let mut dom_buf = [0u16; 256];
        let mut name_len = name_buf.len() as u32;
        let mut dom_len = dom_buf.len() as u32;
        let mut use_kind = SID_NAME_USE::default();
        // SAFETY: `raw` is a validated binary SID (revision 1, full sub-authority length);
        // local buffers with their capacities in UTF-16 units.
        let ok = unsafe {
            LookupAccountSidW(
                PCWSTR::null(),
                PSID(raw.as_ptr().cast_mut().cast()),
                Some(PWSTR(name_buf.as_mut_ptr())),
                &raw mut name_len,
                Some(PWSTR(dom_buf.as_mut_ptr())),
                &raw mut dom_len,
                &raw mut use_kind,
            )
        };
        if ok.is_ok() && name_len > 0 {
            let name =
                String::from_utf16_lossy(&name_buf[..(name_len as usize).min(name_buf.len())]);
            let dom = String::from_utf16_lossy(&dom_buf[..(dom_len as usize).min(dom_buf.len())]);
            let full = if dom.is_empty() {
                name
            } else {
                format!("{dom}\\{name}")
            };
            return Arc::from(full);
        }
    }
    Arc::from(format_sid(raw).unwrap_or_else(|| "?".into()))
}

/// One process entry borrowed from the list buffer: nothing is decoded or allocated until a
/// caller asks for the name, SID or package.
pub(super) struct Entry<'a> {
    pub pid: u32,
    pub parent: u32,
    pub create: u64,
    /// User / kernel CPU time (100 ns units).
    pub user_time: u64,
    pub kernel_time: u64,
    pub threads: u32,
    pub handles: u32,
    pub mem: u64,
    pub commit: u64,
    pub peak_ws: u64,
    pub virtual_size: u64,
    pub hard_faults: u32,
    pub base_priority: i32,
    pub session_id: u32,
    pub read: u64,
    pub write: u64,
    /// Extension fields from class 148 (`None` when class 5 is used).
    pub disk_read: Option<u64>,
    pub disk_write: Option<u64>,
    pub ctx_switches: Option<u64>,
    /// Validated binary SID.
    pub user_sid: Option<&'a [u8]>,
    /// Package full name, UTF-16LE.
    package: Option<&'a [u8]>,
    /// `ImageName`, UTF-16LE (empty: Idle and System, named by PID).
    image_name: &'a [u8],
}

impl Entry<'_> {
    /// Kernel + user, 100 ns.
    fn time(&self) -> u64 {
        self.user_time.wrapping_add(self.kernel_time)
    }

    /// File name and, when `ImageName` is a path (class 148), the full NT path.
    fn names(&self) -> (String, Option<String>) {
        split_image(self.file_name_raw())
    }

    fn file_name_raw(&self) -> String {
        if self.pid == 0 {
            "Idle".to_string()
        } else if self.image_name.is_empty() {
            "System".to_string()
        } else {
            decode_utf16le(self.image_name)
        }
    }

    fn package(&self) -> Option<String> {
        self.package.map(decode_utf16le)
    }

    fn prev(&self) -> Prev {
        (
            self.create,
            self.time(),
            self.read,
            self.write,
            self.disk_read,
            self.disk_write,
        )
    }
}

/// Walks `SYSTEM_PROCESS_INFORMATION` entries; when `full` is true (class 148), also parses
/// `SYSTEM_PROCESS_INFORMATION_EXTENSION` after the extended threads array. Owned copies, for
/// the tests and the fuzz targets (the collector streams through `for_each_entry`).
#[cfg(test)]
pub(super) fn parse_with_ext(b: &[u8], base: usize, full: bool) -> Result<Vec<Raw>, String> {
    let mut out = Vec::new();
    for_each_entry(b, base, full, |e| {
        let (name, image) = e.names();
        out.push(Raw {
            pid: e.pid,
            parent: e.parent,
            name,
            create: e.create,
            user_time: e.user_time,
            kernel_time: e.kernel_time,
            time: e.time(),
            threads: e.threads,
            handles: e.handles,
            mem: e.mem,
            commit: e.commit,
            peak_ws: e.peak_ws,
            virtual_size: e.virtual_size,
            hard_faults: e.hard_faults,
            base_priority: e.base_priority,
            session_id: e.session_id,
            read: e.read,
            write: e.write,
            disk_read: e.disk_read,
            disk_write: e.disk_write,
            ctx_switches: e.ctx_switches,
            user_sid: e.user_sid.map(<[u8]>::to_vec),
            package: e.package(),
            image,
        });
        ControlFlow::Continue(())
    })?;
    Ok(out)
}

/// Calls `f` for each entry, in order, until it breaks. A malformed entry is an error (the
/// entries before it were already visited: callers commit their state only on `Ok`).
pub(super) fn for_each_entry<'a>(
    b: &'a [u8],
    base: usize,
    full: bool,
    mut f: impl FnMut(Entry<'a>) -> ControlFlow<()>,
) -> Result<(), String> {
    let oob = || "process list read out of bounds".to_string();
    let mut off = 0usize;
    loop {
        let end = off.checked_add(ENTRY).ok_or_else(oob)?;
        let e = b.get(off..end).ok_or_else(oob)?;
        let next = u32_at(e, NEXT).ok_or_else(oob)? as usize;
        if next != 0 && next < ENTRY {
            return Err(format!("process entry of {next} bytes is too small"));
        }
        let entry_end = if next == 0 {
            b.len()
        } else {
            off.checked_add(next).ok_or_else(oob)?.min(b.len())
        };
        let pid = u64_at(e, PID).ok_or_else(oob)? as u32;
        let len = usize::from(u16::from_le_bytes([e[NAME_LEN], e[NAME_LEN + 1]]));
        let ptr = u64_at(e, NAME_PTR).ok_or_else(oob)? as usize;
        let image_name: &[u8] = if pid == 0 || len == 0 || ptr == 0 {
            &[]
        } else {
            let start = ptr.checked_sub(base).ok_or_else(oob)?;
            let end = start.checked_add(len).ok_or_else(oob)?;
            b.get(start..end).ok_or_else(oob)?
        };
        let threads = u32_at(e, THREADS).ok_or_else(oob)?;
        let user_time = u64_at(e, USER_TIME).ok_or_else(oob)?;
        let kernel_time = u64_at(e, KERNEL_TIME).ok_or_else(oob)?;

        let (disk_read, disk_write, ctx_switches, user_sid, package) = if full {
            let ext_off = usize::try_from(threads)
                .ok()
                .and_then(|n| n.checked_mul(EXT_THREAD_SIZE))
                .and_then(|t| end.checked_add(t));
            if let Some(x) = ext_off
                && x.checked_add(EXT_MIN)
                    .is_some_and(|e_min| e_min <= entry_end)
                && let Some(ext) = b.get(x..entry_end)
            {
                let dr = u64_at(ext, EXT_DISK_READ);
                let dw = u64_at(ext, EXT_DISK_WRITE);
                let cs = u64_at(ext, EXT_CTX_SWITCHES);
                let sid_off = u32_at(ext, EXT_USER_SID_OFF).unwrap_or(0) as usize;
                let pkg_off = u32_at(ext, EXT_PKG_OFF).unwrap_or(0) as usize;
                (
                    dr,
                    dw,
                    cs,
                    read_sid(ext, sid_off),
                    read_utf16z(ext, pkg_off),
                )
            } else {
                (None, None, None, None, None)
            }
        } else {
            (None, None, None, None, None)
        };

        let flow = f(Entry {
            pid,
            parent: u64_at(e, PARENT).ok_or_else(oob)? as u32,
            create: u64_at(e, CREATE_TIME).ok_or_else(oob)?,
            user_time,
            kernel_time,
            threads,
            handles: u32_at(e, HANDLES).ok_or_else(oob)?,
            mem: u64_at(e, WS_PRIVATE).ok_or_else(oob)?,
            commit: u64_at(e, PAGEFILE).ok_or_else(oob)?,
            peak_ws: u64_at(e, PEAK_WS).ok_or_else(oob)?,
            virtual_size: u64_at(e, VIRTUAL_SIZE).ok_or_else(oob)?,
            hard_faults: u32_at(e, HARD_FAULTS).ok_or_else(oob)?,
            base_priority: u32_at(e, BASE_PRIORITY).ok_or_else(oob)? as i32,
            session_id: u32_at(e, SESSION_ID).ok_or_else(oob)?,
            read: u64_at(e, READ_BYTES).ok_or_else(oob)?,
            write: u64_at(e, WRITE_BYTES).ok_or_else(oob)?,
            disk_read,
            disk_write,
            ctx_switches,
            user_sid,
            package,
            image_name,
        });
        if next == 0 || flow.is_break() {
            return Ok(());
        }
        off = off.checked_add(next).ok_or_else(oob)?;
    }
}

/// Percorre `SYSTEM_PROCESS_INFORMATION` procurando apenas o working set privado de `target_pid`
/// (sem alocar `String` nem decodificar nomes UTF-16 dos demais processos).
fn find_private_ws(b: &[u8], target_pid: u32) -> Result<Option<u64>, String> {
    let oob = || "process list read out of bounds".to_string();
    let mut off = 0usize;
    loop {
        let end = off.checked_add(ENTRY).ok_or_else(oob)?;
        let e = b.get(off..end).ok_or_else(oob)?;
        let pid = u64_at(e, PID).ok_or_else(oob)? as u32;
        if pid == target_pid {
            return Ok(Some(u64_at(e, WS_PRIVATE).ok_or_else(oob)?));
        }
        let next = u32_at(e, NEXT).ok_or_else(oob)? as usize;
        if next == 0 {
            return Ok(None);
        }
        if next < ENTRY {
            return Err(format!("process entry of {next} bytes is too small"));
        }
        off = off.checked_add(next).ok_or_else(oob)?;
    }
}

/// Consecutive reads that use under half of a buffer above 1 MiB before it shrinks.
const SHRINK_AFTER: u8 = 5;

/// Reused `NtQuerySystemInformation` buffer (8-aligned: the entries have 8-byte fields) that
/// gives memory back once the process list stays much smaller than it.
#[derive(Default)]
pub(super) struct ProcBuf {
    buf: Vec<u64>,
    /// Consecutive reads that used under half of the buffer (and it is above 1 MiB).
    small_streak: u8,
    /// Bytes returned by the last read.
    last_len: usize,
}

impl ProcBuf {
    /// Frees the buffer.
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    fn capacity_bytes(&self) -> usize {
        self.buf.capacity() * 8
    }

    /// Replaces the storage with `bytes` zeroed bytes, dropping the old storage first (growth
    /// never holds both at once).
    fn realloc(&mut self, bytes: usize) {
        self.buf = Vec::new();
        self.buf = vec![0; bytes.div_ceil(8)];
    }

    /// Counts a read of `len` bytes for the shrink hysteresis.
    fn note_read(&mut self, len: usize) {
        self.last_len = len;
        self.small_streak = if self.capacity_bytes() > (len * 2).max(1 << 20) {
            self.small_streak.saturating_add(1)
        } else {
            0
        };
    }

    /// After `SHRINK_AFTER` small reads, sizes the buffer to the last read plus 128 KiB.
    fn shrink_if_idle(&mut self) {
        if self.small_streak >= SHRINK_AFTER {
            self.small_streak = 0;
            self.realloc(self.last_len + (128 << 10));
        }
    }

    /// The first `len` bytes of the last read.
    fn bytes(&self, len: usize) -> &[u8] {
        crate::win::u64_bytes(&self.buf, len)
    }

    /// Executes `NtQuerySystemInformation(class)`, returning the populated length (`bytes`).
    fn query(&mut self, class: SYSTEM_INFORMATION_CLASS) -> Result<usize, windows::core::HRESULT> {
        self.shrink_if_idle();
        if self.buf.is_empty() {
            self.realloc(512 << 10);
        }
        loop {
            let bytes = self.buf.len() * 8;
            let mut need = 0u32;
            // SAFETY: owned buffer of `bytes` bytes; local `need`.
            let st = unsafe {
                NtQuerySystemInformation(
                    class,
                    self.buf.as_mut_ptr().cast(),
                    bytes as u32,
                    &raw mut need,
                )
            };
            if st == STATUS_INFO_LENGTH_MISMATCH {
                let want = (need as usize).max(bytes) + (64 << 10);
                if want > MAX_BUF {
                    return Err(windows::core::HRESULT(st.0));
                }
                self.realloc(want);
                continue;
            }
            if st.is_err() {
                return Err(windows::core::HRESULT(st.0));
            }
            let len = (need as usize).min(bytes);
            self.note_read(len);
            return Ok(len);
        }
    }
}

/// Executa `NtQuerySystemInformation(SystemProcessInformation)` reaproveitando `buf` e retorna a
/// fatia de bytes válida.
fn query_raw_buf(buf: &mut ProcBuf) -> Result<&[u8], String> {
    let len = buf
        .query(SystemProcessInformation)
        .map_err(|st| format!("NtQuerySystemInformation: 0x{:08X}", st.0))?;
    Ok(buf.bytes(len))
}

/// Name and creation time of every process in the current class 5 list, or (with `only`) of
/// that PID alone: one kernel query, no process opened, and only the names asked for decoded.
fn identities(only: Option<u32>) -> Result<HashMap<u32, (String, u64)>, String> {
    let mut buf = ProcBuf::default();
    let b = query_raw_buf(&mut buf)?;
    let mut out = HashMap::new();
    for_each_entry(b, b.as_ptr() as usize, false, |e| match only {
        Some(pid) if e.pid != pid => ControlFlow::Continue(()),
        _ => {
            out.insert(e.pid, (e.names().0, e.create));
            if only.is_some() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        }
    })?;
    Ok(out)
}

/// Nome atual do processo `pid`.
#[cfg(test)]
pub fn name_of(pid: u32) -> Result<Option<String>, String> {
    Ok(identity_of(pid)?.map(|(name, _)| name))
}

/// Nome e instante de criação (FILETIME) do processo `pid` agora.
pub fn identity_of(pid: u32) -> Result<Option<(String, u64)>, String> {
    Ok(identities(Some(pid))?.remove(&pid))
}

/// Mapa `pid -> (nome, instante de criação)` da lista atual (uma única consulta ao kernel, sem
/// abrir nenhum processo). Usado para validar a identidade de vários processos em lote.
pub(super) fn identities_now() -> Result<HashMap<u32, (String, u64)>, String> {
    identities(None)
}

/// Processos do sistema cujo fim ou alteração derruba o Windows (tela azul) ou a sessão.
const CRITICAL: [&str; 8] = [
    "csrss.exe",
    "wininit.exe",
    "smss.exe",
    "lsass.exe",
    "services.exe",
    "winlogon.exe",
    "system",
    "registry",
];

/// `true` para processos críticos do sistema (Idle/System ou serviços vitais da sessão).
pub(super) fn is_critical(pid: u32, name: &str) -> bool {
    pid <= 4 || CRITICAL.iter().any(|c| name.eq_ignore_ascii_case(c))
}

/// Encerra o processo `pid` (aba Processos, depois da confirmação). Confere antes que ainda é
/// o mesmo processo (nome e instante de criação: o PID pode ter sido reaproveitado), e recusa
/// os críticos do sistema, o Idle/System e o próprio wintop. Abre só com `PROCESS_TERMINATE`.
pub fn end_process(pid: u32, name: &str, create: u64) -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    if is_critical(pid, name) {
        return Err(format!("{name} is a critical system process (not ended)"));
    }
    if pid == std::process::id() {
        return Err("that is wintop itself (use q to quit)".into());
    }
    match identity_of(pid)? {
        Some((n, c)) if n == name && c == create => {}
        Some(_) => return Err(format!("PID {pid} is now another process (not ended)")),
        None => return Err(format!("{name} (PID {pid}) already exited")),
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "pedido explícito do usuário; só PROCESS_TERMINATE, identidade conferida antes"
    )]
    // SAFETY: PID numérico; o handle passa a ter dono (`own`) logo abaixo.
    let h = unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) }
        .map_err(|e| format!("open {name} (PID {pid}): {e}"))?;
    // SAFETY: OpenProcess teve sucesso; handle válido e sem outro dono.
    let h = unsafe { crate::win::own(h) };
    // SAFETY: handle com PROCESS_TERMINATE aberto acima.
    unsafe { TerminateProcess(HANDLE(h.as_raw_handle()), 1) }
        .map_err(|e| format!("end {name} (PID {pid}): {e}"))
}

/// Working set privado do processo `pid` reaproveitando `buf` (sem alocar nomes de todos os
/// processos; usado pelo `OwnCollector` no Windows 10, onde `PROCESS_MEMORY_COUNTERS_EX2` não
/// existe).
pub(super) fn private_ws_in_buf(buf: &mut ProcBuf, pid: u32) -> Result<u64, String> {
    let b = query_raw_buf(buf)?;
    find_private_ws(b, pid)?.ok_or_else(|| format!("process {pid} not in the process list"))
}

#[cfg(test)]
pub(super) fn private_ws_of(pid: u32) -> Result<u64, String> {
    let mut buf = ProcBuf::default();
    private_ws_in_buf(&mut buf, pid)
}

fn system_time() -> Result<u64, String> {
    let (mut i, mut k, mut u) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    // SAFETY: três FILETIME locais.
    unsafe { GetSystemTimes(Some(&raw mut i), Some(&raw mut k), Some(&raw mut u)) }
        .map_err(|e| format!("GetSystemTimes: {e}"))?;
    Ok(filetime(k) + filetime(u))
}

/// Previous reading of a process:
/// `(create, cpu_time, io_read, io_write, disk_read, disk_write)`.
type Prev = (u64, u64, u64, u64, Option<u64>, Option<u64>);

pub(super) struct ProcCollector {
    /// Reused process list buffer.
    buf: ProcBuf,
    prev: HashMap<u32, Prev>,
    /// The map the next read fills (swapped with `prev`: no reallocation every slow tick).
    prev_scratch: HashMap<u32, Prev>,
    /// Tempo do sistema e instante da leitura anterior.
    prev_sys: Option<(u64, Instant)>,
    /// Use class 148 (`SystemFullProcessInformation`); turns `false` on non-elevated/unsupported.
    use_full: bool,
    /// The last read used class 148 (its disk counters are in `prev`).
    full_read: bool,
    /// Cache of binary SID -> `DOMAIN\Account` (typically ~6 entries across all processes).
    sid_cache: HashMap<Box<[u8]>, Arc<str>>,
    /// Failure of the last socket count (`None`: counted fine, or not asked for).
    conns_err: Option<Missing>,
    /// Socket table buffer and per-PID counts, reused while the `Conns` column is on screen.
    net_buf: Vec<u8>,
    conn_counts: HashMap<u32, u32>,
    /// ETW session of the network columns (only while they are on screen), its failure, and the
    /// bytes per PID of the last reading.
    net: Option<Result<NetTrace, Missing>>,
    net_bytes: HashMap<u32, net_trace::Bytes>,
    /// Drive letter of each volume device, for the `Path` column, and when it was read.
    devices: Vec<(char, String)>,
    devices_at: Option<Instant>,
}

/// Time between the first reading of the rates (tab just opened) and the published one, and the
/// shortest window between two readings.
const WARMUP: std::time::Duration = std::time::Duration::from_millis(300);

/// What one cycle of `ProcCollector` found. `None` = not on screen, so not read.
pub(super) struct Collected {
    pub list: Option<Metric<Vec<Proc>>>,
    /// The socket tables and the network session behind the optional columns (known only when the
    /// list was read: a read that failed never got to them).
    pub conns: Option<Metric<()>>,
    pub net: Option<Metric<()>>,
    /// Private working set of the game in focus, with or without the list.
    pub game_ram: Option<(u32, u64)>,
}

/// How long the drive letter map is reused (a drive mounted later shows within this time).
const DEVICES_TTL: std::time::Duration = std::time::Duration::from_secs(30);

impl ProcCollector {
    pub(super) fn new() -> Self {
        Self {
            // Allocated on the first read (tab opened) and freed by `reset` (tab closed).
            buf: ProcBuf::default(),
            prev: HashMap::new(),
            prev_scratch: HashMap::new(),
            prev_sys: None,
            use_full: true,
            full_read: false,
            sid_cache: HashMap::new(),
            conns_err: None,
            net_buf: Vec::new(),
            conn_counts: HashMap::new(),
            net: None,
            net_bytes: HashMap::new(),
            devices: Vec::new(),
            devices_at: None,
        }
    }

    /// One slow cycle: the list with its rates when a tab shows it (warming up first when the tab
    /// has just opened), and the RAM of the game in focus (`game_pid`, 0 = none).
    ///
    /// `warming`: another source has just started its own rates and needs the same wait.
    /// `wait`: interruptible wait (`true` = stop); stopping returns `None`, so that a shutdown is
    /// not published as failures.
    pub(super) fn collect(
        &mut self,
        view: View,
        game_pid: u32,
        warming: bool,
        wait: impl Fn(std::time::Duration) -> bool,
    ) -> Option<Collected> {
        let wanted = view.procs || view.gpu;
        let mut warming = warming;
        if !wanted {
            self.reset(game_pid != 0);
        } else if !self.primed(view) {
            // A failure shows up in the read below.
            let _ = super::guarded("process", || self.prime(view));
            warming = true;
        }
        if warming && wait(WARMUP) {
            return None;
        }
        if !wanted {
            return Some(Collected {
                list: None,
                conns: None,
                net: None,
                game_ram: (game_pid != 0)
                    .then(|| self.private_ws_cached(game_pid))
                    .flatten()
                    .map(|mem| (game_pid, mem)),
            });
        }
        // Switching between Processes and GPU right after a reading: with a shorter window the
        // system time may not even advance a tick, and the CPU would read 0%.
        if let Some(left) = WARMUP.checked_sub(self.since_last())
            && wait(left)
        {
            return None;
        }
        let list = super::guarded("process", || self.read(view));
        let source =
            |on: bool, e: Option<Missing>| (on && list.is_ok()).then(|| e.map_or(Ok(()), Err));
        let conns = source(view.conns, self.conns_error());
        let net = source(view.net, self.net_error());
        let game_ram = match &list {
            _ if game_pid == 0 => None,
            Ok(l) => l.iter().find(|p| p.pid == game_pid).map(|p| p.mem),
            Err(_) => self.private_ws_cached(game_pid),
        }
        .map(|mem| (game_pid, mem));
        Some(Collected {
            list: Some(list),
            conns,
            net,
            game_ram,
        })
    }

    /// Sem leitura anterior (a aba acabou de abrir): as taxas só existem a partir da 2ª. With
    /// `full_procs`, the previous read must also have been class 148 (the disk rates need its
    /// counters); with `net`, the network session must be counting already (or have failed).
    fn primed(&self, view: View) -> bool {
        self.prev_sys.is_some()
            && (self.full_read || !(view.full_procs && self.use_full))
            && (self.net.is_some() || !view.net)
    }

    /// Starts or stops the network session, following the columns. A failure stays until they
    /// leave the screen: no new attempt on every reading.
    fn follow_net(&mut self, wanted: bool) {
        if !wanted {
            self.net = None;
            self.net_bytes = HashMap::new();
            return;
        }
        match &self.net {
            None => self.net = Some(NetTrace::start().map_err(|e| Missing::Fail(e.into()))),
            // Zeros from a dead session would look like an idle network.
            Some(Ok(t)) if !t.alive() => {
                self.net = Some(Err(Missing::Fail("the ETW session was stopped".into())));
            }
            Some(_) => {}
        }
    }

    /// Failure of the network session.
    fn net_error(&self) -> Option<Missing> {
        self.net.as_ref()?.as_ref().err().cloned()
    }

    /// Tempo desde a última leitura (`MAX` sem leitura).
    fn since_last(&self) -> std::time::Duration {
        self.prev_sys
            .map_or(std::time::Duration::MAX, |(_, t)| t.elapsed())
    }

    /// Forgets the readings (tab closed: the next opening starts from scratch). With `keep_buf`
    /// (a game in focus needs its RAM through the class 5 list) the buffer is kept, unless it is
    /// above 2 MiB (left over from class 148): class 5 then reallocates its smaller one.
    fn reset(&mut self, keep_buf: bool) {
        self.prev = HashMap::new();
        self.prev_scratch = HashMap::new();
        self.net_buf = Vec::new();
        self.conn_counts = HashMap::new();
        self.follow_net(false);
        self.prev_sys = None;
        if !keep_buf || self.buf.capacity_bytes() > (2 << 20) {
            self.buf.clear();
        }
    }

    /// Working set privado de `pid` reaproveitando o buffer (sem abrir o processo nem alocar
    /// nomes de todos os processos: seguro para anticheat). Usado na aba Geral para mostrar a RAM
    /// do jogo na barra da memória.
    fn private_ws_cached(&mut self, pid: u32) -> Option<u64> {
        let b = query_raw_buf(&mut self.buf).ok()?;
        find_private_ws(b, pid).ok()?
    }

    /// Reads the process list into the buffer: class 148 with `full` (while available), else
    /// class 5. Returns the populated length and whether it is class 148.
    fn query_list(&mut self, full: bool) -> Result<(usize, bool), String> {
        if full && self.use_full {
            match self.buf.query(SYSTEM_FULL_PROCESS_INFORMATION) {
                Ok(len) => return Ok((len, true)),
                Err(st)
                    if st.0 == STATUS_ACCESS_DENIED.0
                        || st.0 == STATUS_INVALID_INFO_CLASS.0
                        || st.0 == STATUS_NOT_IMPLEMENTED.0 =>
                {
                    self.use_full = false;
                }
                Err(st) => {
                    return Err(format!("NtQuerySystemInformation(148): 0x{:08X}", st.0));
                }
            }
        }
        self.buf
            .query(SystemProcessInformation)
            .map(|len| (len, false))
            .map_err(|st| format!("NtQuerySystemInformation: 0x{:08X}", st.0))
    }

    /// Warm-up read (a tab just opened): only the counters the rates need, without decoding
    /// names, SIDs or paths and without the socket tables. The network session starts here.
    fn prime(&mut self, view: View) -> Metric<()> {
        self.follow_net(view.net);
        let (len, ext) = self.query_list(view.full_procs).or_else(fail)?;
        let sys = system_time().or_else(fail)?;
        let b = self.buf.bytes(len);
        let next = &mut self.prev_scratch;
        next.clear();
        for_each_entry(b, b.as_ptr() as usize, ext, |e| {
            next.insert(e.pid, e.prev());
            ControlFlow::Continue(())
        })
        .or_else(fail)?;
        std::mem::swap(&mut self.prev, &mut self.prev_scratch);
        self.prev_sys = Some((sys, Instant::now()));
        self.full_read = ext;
        Ok(())
    }

    /// Failure of the socket count in the last `read(true)`.
    fn conns_error(&self) -> Option<Missing> {
        self.conns_err.clone()
    }

    /// Reads every process. `view.conns`: also count each one's sockets (only while the `Conns`
    /// column is visible: four system-wide tables per read). `view.net`: also the network bytes
    /// of each one. `view.full_procs`: class 148 (user, disk, path, package); without it, the
    /// lighter class 5.
    fn read(&mut self, view: View) -> Metric<Vec<Proc>> {
        self.follow_net(view.net);
        let net_secs = match &mut self.net {
            Some(Ok(t)) => Some(t.read(&mut self.net_bytes)),
            _ => None,
        };
        let (len, ext) = self.query_list(view.full_procs).or_else(fail)?;
        let sys = system_time().or_else(fail)?;
        let counted = if view.conns {
            match super::proc_net::connection_counts(&mut self.net_buf, &mut self.conn_counts) {
                Ok(()) => {
                    self.conns_err = None;
                    true
                }
                Err(e) => {
                    self.conns_err = Some(Missing::Fail(e.into()));
                    false
                }
            }
        } else {
            // Column hidden: give the table memory back.
            self.conns_err = None;
            self.net_buf = Vec::new();
            self.conn_counts = HashMap::new();
            false
        };
        let now = Instant::now();
        let prev_sys = self.prev_sys;
        // Drive letters for the `Path` column, refreshed at the first path after the TTL.
        let mut devices_due = self.devices_at.is_none_or(|t| t.elapsed() >= DEVICES_TTL);
        let Self {
            buf,
            prev,
            prev_scratch,
            sid_cache,
            devices,
            devices_at,
            conn_counts,
            net_bytes,
            ..
        } = self;
        let counts = counted.then_some(&*conn_counts);
        let b = buf.bytes(len);
        prev_scratch.clear();
        let mut out = Vec::with_capacity(prev.len());
        for_each_entry(b, b.as_ptr() as usize, ext, |r| {
            prev_scratch.insert(r.pid, r.prev());
            // O Idle (PID 0) não é processo: o tempo dele é o ocioso da máquina.
            if r.pid == 0 {
                return ControlFlow::Continue(());
            }
            let time = r.time();
            let old = prev.get(&r.pid).filter(|p| p.0 == r.create);
            let (cpu, io_read, io_write, disk_read, disk_write) = match (old, prev_sys) {
                (Some(p), Some((s0, t0))) => {
                    let ds = sys.saturating_sub(s0);
                    let secs = now.duration_since(t0).as_secs_f64();
                    let cpu = if ds > 0 {
                        (time.saturating_sub(p.1) as f64 / ds as f64 * 100.0).clamp(0.0, 100.0)
                    } else {
                        0.0
                    };
                    let rate = |a: u64, b: u64| {
                        if secs > 0.0 {
                            a.saturating_sub(b) as f64 / secs
                        } else {
                            0.0
                        }
                    };
                    let dr = match (r.disk_read, p.4) {
                        (Some(a), Some(b)) => rate(a, b),
                        _ => 0.0,
                    };
                    let dw = match (r.disk_write, p.5) {
                        (Some(a), Some(b)) => rate(a, b),
                        _ => 0.0,
                    };
                    (cpu, rate(r.read, p.2), rate(r.write, p.3), dr, dw)
                }
                _ => (0.0, 0.0, 0.0, 0.0, 0.0),
            };
            let user = r.user_sid.map(|sid| {
                if let Some(cached) = sid_cache.get(sid) {
                    Arc::clone(cached)
                } else {
                    let resolved = resolve_sid(sid);
                    // Cap cache to guard against pathological ephemeral SIDs.
                    if sid_cache.len() < 256 {
                        sid_cache.insert(sid.into(), Arc::clone(&resolved));
                    }
                    resolved
                }
            });
            let (name, image) = r.names();
            if image.is_some() && devices_due {
                *devices = super::proc_path::dos_devices();
                *devices_at = Some(Instant::now());
                devices_due = false;
            }
            out.push(Proc {
                pid: r.pid,
                parent: r.parent,
                name,
                create: r.create,
                cpu,
                mem: r.mem,
                commit: r.commit,
                threads: r.threads,
                handles: r.handles,
                io_read,
                io_write,
                disk_read,
                disk_write,
                user_time: r.user_time,
                kernel_time: r.kernel_time,
                peak_ws: r.peak_ws,
                virtual_size: r.virtual_size,
                hard_faults: r.hard_faults,
                base_priority: r.base_priority,
                session_id: r.session_id,
                io_read_total: r.read,
                io_write_total: r.write,
                disk_read_total: r.disk_read,
                disk_write_total: r.disk_write,
                ctx_switches: r.ctx_switches,
                user,
                package: r.package(),
                net: net_secs.map(|secs| {
                    let [received, sent] = net_bytes.get(&r.pid).copied().unwrap_or_default();
                    (received as f64 / secs, sent as f64 / secs)
                }),
                connections: counts.map(|c| c.get(&r.pid).copied().unwrap_or(0)),
                // DOS path when a drive letter maps the volume; else the NT path as it is.
                path: image.map(|nt| super::proc_path::dos_path(&nt, devices).unwrap_or(nt)),
            });
            ControlFlow::Continue(())
        })
        .or_else(fail)?;
        std::mem::swap(prev, prev_scratch);
        self.prev_sys = Some((sys, now));
        self.full_read = ext;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLASS_5: View = View {
        procs: true,
        gpu: false,
        conns: false,
        net: false,
        full_procs: false,
    };
    const FULL: View = View {
        full_procs: true,
        ..CLASS_5
    };

    /// The buffer shrinks only after `SHRINK_AFTER` consecutive small reads, to the last read
    /// plus 128 KiB; a large read in between resets the streak; growth drops the old storage.
    #[test]
    fn proc_buf_shrinks_with_hysteresis() {
        let mut b = ProcBuf::default();
        b.realloc(6 << 20);
        assert_eq!(b.capacity_bytes(), 6 << 20);
        let small = 700 << 10;
        for _ in 0..SHRINK_AFTER - 1 {
            b.note_read(small);
            b.shrink_if_idle();
        }
        assert_eq!(b.capacity_bytes(), 6 << 20, "not yet");
        // A read that fills over half of the buffer resets the streak.
        b.note_read(4 << 20);
        b.shrink_if_idle();
        for _ in 0..SHRINK_AFTER - 1 {
            b.note_read(small);
            b.shrink_if_idle();
        }
        assert_eq!(b.capacity_bytes(), 6 << 20, "streak was reset");
        b.note_read(small);
        b.shrink_if_idle();
        assert_eq!(b.capacity_bytes(), small + (128 << 10));
        assert_eq!(b.small_streak, 0);
        assert!(b.buf.iter().all(|&w| w == 0));
        // At or below 1 MiB the buffer is never considered oversized.
        b.realloc(1 << 20);
        for _ in 0..3 * SHRINK_AFTER {
            b.note_read(16);
            b.shrink_if_idle();
        }
        assert_eq!(b.capacity_bytes(), 1 << 20);
        b.clear();
        assert_eq!(b.capacity_bytes(), 0);
    }

    /// `reset(true)` keeps a class 5 sized buffer but drops a class 148 sized one.
    #[test]
    fn reset_keeps_only_a_small_buffer() {
        let mut c = ProcCollector::new();
        c.buf.realloc(1 << 20);
        c.reset(true);
        assert_eq!(c.buf.capacity_bytes(), 1 << 20);
        c.buf.realloc(4 << 20);
        c.reset(true);
        assert_eq!(c.buf.capacity_bytes(), 0);
        c.buf.realloc(1 << 20);
        c.reset(false);
        assert_eq!(c.buf.capacity_bytes(), 0);
    }

    /// Sockets are counted only when asked for (the `Conns` column), and then the own
    /// process's listener is seen.
    #[test]
    fn socket_count_only_when_asked() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let me = std::process::id();
        let mut c = ProcCollector::new();
        let off = c.read(FULL).expect("read without sockets");
        assert!(off.iter().all(|p| p.connections.is_none()));
        assert_eq!(c.conns_error(), None);
        let on = c
            .read(View {
                conns: true,
                ..FULL
            })
            .expect("read with sockets");
        let own = on.iter().find(|p| p.pid == me).expect("own process");
        assert!(own.connections.is_some_and(|n| n >= 1), "{own:?}");
        assert_eq!(c.conns_error(), None);
        drop(listener);
    }

    /// A cycle warms up once when the tab opens, keeps a minimum window between readings, reports
    /// only the sources that are on screen, and gives the RAM of the game with the tab open or
    /// closed.
    #[test]
    fn one_cycle_waits_and_reports_what_is_on_screen() {
        use std::cell::RefCell;
        let me = std::process::id();
        let waits = RefCell::new(Vec::new());
        let sleep = |d: std::time::Duration| {
            waits.borrow_mut().push(d);
            std::thread::sleep(d);
            false
        };
        let mut c = ProcCollector::new();

        // Nothing on screen: no list and no wait.
        let hidden = c.collect(View::default(), me, false, sleep).expect("cycle");
        assert!(hidden.list.is_none() && hidden.conns.is_none() && hidden.net.is_none());
        assert!(hidden.game_ram.is_some_and(|(pid, b)| pid == me && b > 0));
        assert!(waits.borrow().is_empty());
        let none = c.collect(View::default(), 0, false, sleep).expect("cycle");
        assert_eq!(none.game_ram, None);

        // Tab opened: one wait of the whole window, then a list with rates.
        let done = std::sync::atomic::AtomicBool::new(false);
        let open = std::thread::scope(|s| {
            s.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    std::hint::spin_loop();
                }
            });
            let open = c.collect(CLASS_5, me, false, sleep);
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            open.expect("cycle")
        });
        let list = open.list.expect("on screen").expect("read");
        let own = list.iter().find(|p| p.pid == me).expect("own process");
        assert!(own.cpu > 0.0, "{own:?}");
        assert_eq!(open.game_ram, Some((me, own.mem)));
        assert!(open.conns.is_none() && open.net.is_none(), "columns hidden");
        assert_eq!(waits.take()[0], WARMUP);

        // Again right away: only the rest of the window. The column's source is reported.
        let view = View {
            conns: true,
            ..CLASS_5
        };
        // As if read just now, however slow the machine is.
        c.prev_sys = c.prev_sys.map(|(sys, _)| (sys, Instant::now()));
        let next = c.collect(view, 0, false, sleep).expect("cycle");
        assert_eq!((next.conns, next.net), (Some(Ok(())), None));
        assert!(next.game_ram.is_none());
        assert!(matches!(waits.take()[..], [d] if d <= WARMUP));

        // Stopping during the wait publishes nothing; closing the tab starts over.
        assert!(c.collect(CLASS_5, 0, true, |_| true).is_none());
        let _ = c.collect(View::default(), 0, false, sleep);
        assert!(!c.primed(CLASS_5));
    }

    /// The warm-up read fills only the rate counters; a class 5 read (`full = false`) has no
    /// user, disk or path; going back to class 148 needs a new warm-up (its disk counters).
    #[test]
    fn prime_and_class_5_read() {
        let mut c = ProcCollector::new();
        c.prime(CLASS_5).expect("prime");
        assert!(c.primed(CLASS_5));
        assert!(!c.prev.is_empty());
        assert_eq!(c.primed(FULL), !c.use_full);
        std::thread::sleep(std::time::Duration::from_millis(50));
        let list = c.read(CLASS_5).expect("class 5 read");
        let me = list
            .iter()
            .find(|p| p.pid == std::process::id())
            .expect("own process");
        assert!(me.user.is_none() && me.path.is_none() && me.disk_read_total.is_none());
        c.prime(FULL).expect("prime 148");
        assert!(c.primed(FULL) && c.primed(CLASS_5));
    }

    /// PID reaproveitado (instante de criação diferente): não herda o tempo do processo antigo.
    #[test]
    fn pid_reaproveitado_nao_herda_o_tempo() {
        let mut c = ProcCollector::new();
        c.read(FULL).expect("1ª leitura");
        let me = std::process::id();
        // O "antigo" dono do PID tinha tempo 0 e outro instante de criação.
        let (create, ..) = c.prev[&me];
        c.prev
            .insert(me, (create.wrapping_add(1), 0, 0, 0, Some(0), Some(0)));
        std::thread::sleep(std::time::Duration::from_millis(50));
        let list = c.read(FULL).expect("2ª leitura");
        let p = list
            .iter()
            .find(|p| p.pid == me)
            .expect("o próprio processo");
        assert_eq!((p.cpu, p.io_read, p.io_write), (0.0, 0.0, 0.0), "{p:?}");
    }

    /// Carga conhecida: 512 MB privados tocados aparecem no working set privado do processo
    /// (igual ao que o próprio wintop mede de si pela outra API).
    #[test]
    #[ignore = "mede memória real: rodar sozinho (--test-threads=1)"]
    fn memoria_conhecida() {
        const MB: u64 = 1 << 20;
        let me = std::process::id();
        let before = private_ws_of(me).expect("antes");
        let mut v = vec![0u8; 512 << 20];
        for i in (0..v.len()).step_by(4096) {
            v[i] = 1;
        }
        let after = private_ws_of(me).expect("depois");
        std::hint::black_box(&v);
        let grew = (after.saturating_sub(before)) / MB;
        println!("working set privado: +{grew} MB (esperado ~512)");
        assert!((500..=540).contains(&grew), "{grew}");
        let mut own = super::super::own::OwnCollector::new();
        let o = own.read().expect("consumo próprio");
        let ws = o.private_ws.expect("ws privado");
        let diff = ws.abs_diff(after) as f64 / after as f64;
        assert!(diff < 0.05, "OwnCollector {ws} × lista {after}");
    }

    /// Monta uma entrada com o nome logo depois da parte fixa.
    fn entry(pid: u64, name: &str, next: u32, base: usize, at: usize) -> Vec<u8> {
        let mut e = vec![0u8; ENTRY];
        let w: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        e[NEXT..NEXT + 4].copy_from_slice(&next.to_le_bytes());
        e[THREADS..THREADS + 4].copy_from_slice(&7u32.to_le_bytes());
        e[NAME_LEN..NAME_LEN + 2].copy_from_slice(&(w.len() as u16).to_le_bytes());
        let ptr = if w.is_empty() { 0 } else { base + at + ENTRY };
        e[NAME_PTR..NAME_PTR + 8].copy_from_slice(&(ptr as u64).to_le_bytes());
        e[PID..PID + 8].copy_from_slice(&pid.to_le_bytes());
        e[WS_PRIVATE..WS_PRIVATE + 8].copy_from_slice(&4096u64.to_le_bytes());
        e[USER_TIME..USER_TIME + 8].copy_from_slice(&10u64.to_le_bytes());
        e[KERNEL_TIME..KERNEL_TIME + 8].copy_from_slice(&5u64.to_le_bytes());
        e.extend(w);
        e.resize(e.len().next_multiple_of(8), 0);
        e
    }

    #[test]
    fn percorre_as_entradas() {
        let base = 0x1000_0000;
        let a = entry(0, "", 0, base, 0);
        let mut b = a;
        let next = b.len() as u32;
        b[NEXT..NEXT + 4].copy_from_slice(&next.to_le_bytes());
        b.extend(entry(1234, "game.exe", 0, base, next as usize));
        let list = parse(&b, base).expect("lista");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Idle");
        assert_eq!(list[1].pid, 1234);
        assert_eq!(list[1].name, "game.exe");
        assert_eq!(list[1].time, 15);
        assert_eq!(list[1].threads, 7);
        assert_eq!(list[1].mem, 4096);
    }

    #[test]
    fn fuzz_lista_de_processos() {
        let base = 0x1000_0000;
        let mut b = entry(0, "", 0, base, 0);
        let next = b.len() as u32;
        b[NEXT..NEXT + 4].copy_from_slice(&next.to_le_bytes());
        b.extend(entry(1234, "game.exe", 0, base, next as usize));
        crate::fuzz::run("processos", &[b], 4096, |r, b| {
            // Base de vez em quando perto do fim do espaço de endereços (aritmética no limite).
            let base = if r.chance(8) {
                usize::MAX - r.below(4096)
            } else {
                base
            };
            if let Ok(list) = parse(b, base) {
                // Cada entrada ocupa pelo menos a parte fixa.
                assert!(!list.is_empty() && list.len() <= b.len() / ENTRY);
                // `find_private_ws` deve concordar com `parse` para um PID presente e um ausente.
                let first = &list[0];
                assert_eq!(find_private_ws(b, first.pid), Ok(Some(first.mem)));
                if !list.iter().any(|p| p.pid == u32::MAX) {
                    assert_eq!(find_private_ws(b, u32::MAX), Ok(None));
                }
            } else {
                let _ = find_private_ws(b, 1234);
            }
        });
    }

    #[test]
    fn ponteiro_fora_do_buffer_e_erro() {
        let base = 0x1000_0000;
        let mut e = entry(8, "x.exe", 0, base, 0);
        // Nome apontando para antes do buffer.
        e[NAME_PTR..NAME_PTR + 8].copy_from_slice(&0x10u64.to_le_bytes());
        assert!(parse(&e, base).is_err());
        // Entrada cortada.
        assert!(parse(&e[..ENTRY - 1], base).is_err());
        // Próxima entrada menor que a parte fixa (laço infinito ou leitura torta).
        let mut l = entry(8, "x.exe", 4, base, 0);
        l.extend(vec![0; ENTRY]);
        assert!(parse(&l, base).is_err());
    }

    /// Builds a valid class 148 (`SystemFullProcessInformation`) entry with 1 extended thread,
    /// disk counters, context switches, a SYSTEM SID (`S-1-5-18`) and an optional package name.
    fn full_entry(pid: u64, name: &str, pkg: &str, base: usize, at: usize) -> Vec<u8> {
        let mut e = vec![0u8; ENTRY];
        let w_name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        e[THREADS..THREADS + 4].copy_from_slice(&1u32.to_le_bytes());
        e[HARD_FAULTS..HARD_FAULTS + 4].copy_from_slice(&42u32.to_le_bytes());
        e[BASE_PRIORITY..BASE_PRIORITY + 4].copy_from_slice(&8i32.to_le_bytes());
        e[SESSION_ID..SESSION_ID + 4].copy_from_slice(&1u32.to_le_bytes());
        e[VIRTUAL_SIZE..VIRTUAL_SIZE + 8].copy_from_slice(&(8u64 << 30).to_le_bytes());
        e[PEAK_WS..PEAK_WS + 8].copy_from_slice(&(2u64 << 30).to_le_bytes());
        e[PID..PID + 8].copy_from_slice(&pid.to_le_bytes());
        e[WS_PRIVATE..WS_PRIVATE + 8].copy_from_slice(&(1u64 << 30).to_le_bytes());
        // 1 extended thread (`EXT_THREAD_SIZE` bytes) immediately after the fixed header.
        e.resize(ENTRY + EXT_THREAD_SIZE, 0);
        let ext_start = e.len();
        let mut ext = vec![0u8; EXT_MIN];
        ext[EXT_DISK_READ..EXT_DISK_READ + 8].copy_from_slice(&(123_456u64).to_le_bytes());
        ext[EXT_DISK_WRITE..EXT_DISK_WRITE + 8].copy_from_slice(&(654_321u64).to_le_bytes());
        ext[EXT_CTX_SWITCHES..EXT_CTX_SWITCHES + 8].copy_from_slice(&(9_876_543u64).to_le_bytes());
        // SID S-1-5-18 (NT AUTHORITY\SYSTEM): rev=1, sub_count=1, auth=5, sub[0]=18.
        let sid_off = ext.len() as u32;
        ext.extend_from_slice(&[1, 1, 0, 0, 0, 0, 0, 5]);
        ext.extend_from_slice(&18u32.to_le_bytes());
        ext[EXT_USER_SID_OFF..EXT_USER_SID_OFF + 4].copy_from_slice(&sid_off.to_le_bytes());
        if !pkg.is_empty() {
            let pkg_off = ext.len() as u32;
            for u in pkg.encode_utf16().chain(std::iter::once(0)) {
                ext.extend_from_slice(&u.to_le_bytes());
            }
            ext[EXT_PKG_OFF..EXT_PKG_OFF + 4].copy_from_slice(&pkg_off.to_le_bytes());
        }
        e.extend_from_slice(&ext);
        let name_off = e.len();
        e.extend_from_slice(&w_name);
        e[NAME_LEN..NAME_LEN + 2].copy_from_slice(&(w_name.len() as u16).to_le_bytes());
        let name_ptr = if w_name.is_empty() {
            0
        } else {
            base + at + name_off
        };
        e[NAME_PTR..NAME_PTR + 8].copy_from_slice(&(name_ptr as u64).to_le_bytes());
        e.resize(e.len().next_multiple_of(8), 0);
        assert_eq!(ext_start, ENTRY + EXT_THREAD_SIZE);
        e
    }

    #[test]
    fn class148_parses_extension_sid_disk_and_package() {
        let base = 0x2000_0000;
        let buf = full_entry(4242, "app.exe", "Contoso.App_1.0_x64", base, 0);
        let list = parse_with_ext(&buf, base, true).expect("class 148 parse");
        assert_eq!(list.len(), 1);
        let p = &list[0];
        assert_eq!(p.pid, 4242);
        assert_eq!(p.name, "app.exe");
        assert_eq!(p.hard_faults, 42);
        assert_eq!(p.base_priority, 8);
        assert_eq!(p.session_id, 1);
        assert_eq!(p.disk_read, Some(123_456));
        assert_eq!(p.disk_write, Some(654_321));
        assert_eq!(p.ctx_switches, Some(9_876_543));
        assert_eq!(p.package.as_deref(), Some("Contoso.App_1.0_x64"));
        let sid = p.user_sid.as_deref().expect("SID");
        assert_eq!(format_sid(sid).as_deref(), Some("S-1-5-18"));
        assert_eq!(p.image, None);
    }

    /// Class 148 puts the whole NT path in `ImageName`: the name keeps only the file (what the
    /// identity and critical-process checks compare) and the path goes to `image`.
    #[test]
    fn class148_image_path_splits_into_name_and_path() {
        let base = 0x2000_0000;
        let nt = r"\Device\HarddiskVolume5\Windows\System32\csrss.exe";
        let buf = full_entry(1132, nt, "", base, 0);
        let p = &parse_with_ext(&buf, base, true).expect("class 148 parse")[0];
        assert_eq!(p.name, "csrss.exe");
        assert_eq!(p.image.as_deref(), Some(nt));
        assert!(is_critical(p.pid, &p.name));
        assert_eq!(split_image("System".into()), ("System".into(), None));
        assert_eq!(split_image(r"C:\dir\".into()), (r"C:\dir\".into(), None));
    }

    #[test]
    fn fuzz_full_process_list() {
        let base = 0x2000_0000;
        let mut b = full_entry(4, "System", "", base, 0);
        let next = b.len() as u32;
        b[NEXT..NEXT + 4].copy_from_slice(&next.to_le_bytes());
        b.extend(full_entry(
            4242,
            "app.exe",
            "Contoso.App_1.0_x64",
            base,
            next as usize,
        ));
        crate::fuzz::run("full_process_list", &[b], 4096, |r, b| {
            let base = if r.chance(8) {
                usize::MAX - r.below(4096)
            } else {
                base
            };
            if let Ok(list) = parse_with_ext(b, base, true) {
                assert!(!list.is_empty() && list.len() <= b.len() / ENTRY);
                for p in &list {
                    if let Some(sid) = &p.user_sid {
                        assert!(format_sid(sid).is_some(), "read_sid must validate SID");
                    }
                }
            }
        });
    }

    /// Carga conhecida: uma thread ocupada o tempo todo = 1 lógico inteiro = 100/N % do
    /// sistema; e I/O conhecido: 64 MB gravados num arquivo temporário.
    #[test]
    #[ignore = "mede carga real: rodar sozinho (--test-threads=1)"]
    fn carga_conhecida() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let n = std::thread::available_parallelism().map_or(1, std::num::NonZero::get) as f64;
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let spin = std::thread::spawn(move || {
            let mut x = 0u64;
            while !s.load(Ordering::Relaxed) {
                x = std::hint::black_box(x.wrapping_add(1));
            }
        });
        let mut c = ProcCollector::new();
        c.read(FULL).expect("1ª leitura");
        let t0 = std::time::Instant::now();
        let path = std::env::temp_dir().join(format!("wintop_io_{}.bin", std::process::id()));
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&path).expect("arquivo temporário");
            let block = vec![7u8; 1 << 20];
            for _ in 0..64 {
                f.write_all(&block).expect("gravação");
            }
            f.sync_all().expect("sync");
        }
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let list = c.read(FULL).expect("2ª leitura");
        let secs = t0.elapsed().as_secs_f64();
        stop.store(true, Ordering::Relaxed);
        spin.join().expect("thread");
        let _ = std::fs::remove_file(&path);
        let me = list
            .iter()
            .find(|p| p.pid == std::process::id())
            .expect("o próprio processo");
        let expected = 100.0 / n;
        let written = me.io_write * secs / f64::from(1 << 20);
        println!(
            "CPU {:.2}% (esperado ~{expected:.2}%), gravado ~{written:.1} MB",
            me.cpu
        );
        assert!(
            (me.cpu - expected).abs() < expected * 0.25,
            "{} × {expected}",
            me.cpu
        );
        assert!(written >= 60.0, "{written} MB");
    }

    #[test]
    fn lista_real_tem_o_proprio_processo() {
        let mut c = ProcCollector::new();
        assert!(!c.primed(FULL));
        c.read(FULL).expect("1ª leitura");
        assert!(c.primed(FULL));
        std::thread::sleep(std::time::Duration::from_millis(200));
        let list = c.read(FULL).expect("2ª leitura");
        let me = std::process::id();
        let p = list
            .iter()
            .find(|p| p.pid == me)
            .expect("o próprio processo");
        assert!(p.name.to_ascii_lowercase().contains("wintop"), "{}", p.name);
        // The name is the file name only, as in the identity check (class 5), so actions on a
        // process (end, affinity, priority) match it; the path, when class 148 gives one, is
        // this test binary.
        assert!(!p.name.contains('\\'), "{}", p.name);
        let (id_name, _) = identity_of(me).expect("identity").expect("own process");
        assert_eq!(p.name, id_name);
        if let Some(path) = &p.path {
            let exe = std::env::current_exe().expect("current exe");
            assert!(
                path.eq_ignore_ascii_case(&exe.to_string_lossy()),
                "{path} vs {}",
                exe.display()
            );
        }
        assert!(
            list.iter()
                .any(|p| p.name.eq_ignore_ascii_case("csrss.exe") && is_critical(p.pid, &p.name)),
            "csrss.exe listed by its file name"
        );
        assert!(p.threads >= 1 && p.mem > 0, "{p:?}");
        assert!(list.iter().any(|p| p.pid == 4), "System");
        assert!(list.iter().all(|p| p.pid != 0), "sem o Idle");
    }

    #[test]
    fn encerrar_processo_recusa_os_perigosos() {
        assert!(end_process(4, "System", 0).is_err());
        assert!(end_process(900, "csrss.exe", 1).is_err());
        assert!(end_process(901, "LSASS.EXE", 1).is_err());
        let me = std::process::id();
        assert!(
            end_process(me, "wintop.exe", 1)
                .unwrap_err()
                .contains("wintop itself")
        );
    }

    #[test]
    fn encerrar_processo_confere_a_identidade_e_encerra() {
        let ping = crate::win::system_dir().expect("System32").join("PING.EXE");
        let mut child = std::process::Command::new(&ping)
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("ping");
        let pid = child.id();
        let (name, create) = identity_of(pid).expect("lista").expect("ping na lista");
        // Instante de criação diferente: é "outro processo" com o mesmo PID, não encerra.
        assert!(
            end_process(pid, &name, create + 1)
                .unwrap_err()
                .contains("another process")
        );
        end_process(pid, &name, create).expect("encerra");
        let status = child.wait().expect("espera");
        assert_eq!(status.code(), Some(1));
    }
}
