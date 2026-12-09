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
use std::time::Instant;

use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Win32::Foundation::{FILETIME, STATUS_INFO_LENGTH_MISMATCH};
use windows::Win32::System::Threading::GetSystemTimes;

use crate::model::{Metric, Proc, fail};
use crate::win::filetime;

// Offsets em `SYSTEM_PROCESS_INFORMATION` (x64).
const NEXT: usize = 0x00;
const THREADS: usize = 0x04;
const WS_PRIVATE: usize = 0x08;
const CREATE_TIME: usize = 0x20;
const USER_TIME: usize = 0x28;
const KERNEL_TIME: usize = 0x30;
const NAME_LEN: usize = 0x38;
const NAME_PTR: usize = 0x40;
const PID: usize = 0x50;
const PARENT: usize = 0x58;
const HANDLES: usize = 0x60;
const PAGEFILE: usize = 0xB8;
const READ_BYTES: usize = 0xE8;
const WRITE_BYTES: usize = 0xF0;
/// Tamanho da parte fixa (as threads vêm depois).
const ENTRY: usize = 0x100;
/// Teto do buffer (milhares de processos com centenas de threads cabem em poucos MB).
const MAX_BUF: usize = 64 << 20;

/// Um processo cru, antes das taxas.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Raw {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
    pub create: u64,
    /// Kernel + user, 100 ns.
    pub time: u64,
    pub threads: u32,
    pub handles: u32,
    pub mem: u64,
    pub commit: u64,
    pub read: u64,
    pub write: u64,
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// Percorre as entradas. `base` = endereço do buffer na memória: o nome de cada processo é um
/// ponteiro para dentro do mesmo buffer, aceito só se cair dentro dele.
pub(super) fn parse(b: &[u8], base: usize) -> Result<Vec<Raw>, String> {
    let oob = || "process list read out of bounds".to_string();
    let mut out = Vec::new();
    let mut off = 0usize;
    loop {
        let end = off.checked_add(ENTRY).ok_or_else(oob)?;
        let e = b.get(off..end).ok_or_else(oob)?;
        let pid = u64_at(e, PID).ok_or_else(oob)? as u32;
        let len = usize::from(u16::from_le_bytes([e[NAME_LEN], e[NAME_LEN + 1]]));
        let ptr = u64_at(e, NAME_PTR).ok_or_else(oob)? as usize;
        let name = if pid == 0 {
            "Idle".to_string()
        } else if len == 0 || ptr == 0 {
            "System".to_string()
        } else {
            let start = ptr.checked_sub(base).ok_or_else(oob)?;
            let end = start.checked_add(len).ok_or_else(oob)?;
            let raw = b.get(start..end).ok_or_else(oob)?;
            char::decode_utf16(
                raw.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_le_bytes(*c)),
            )
            .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
        };
        out.push(Raw {
            pid,
            parent: u64_at(e, PARENT).ok_or_else(oob)? as u32,
            name,
            create: u64_at(e, CREATE_TIME).ok_or_else(oob)?,
            time: u64_at(e, USER_TIME)
                .ok_or_else(oob)?
                .wrapping_add(u64_at(e, KERNEL_TIME).ok_or_else(oob)?),
            threads: u32_at(e, THREADS).ok_or_else(oob)?,
            handles: u32_at(e, HANDLES).ok_or_else(oob)?,
            mem: u64_at(e, WS_PRIVATE).ok_or_else(oob)?,
            commit: u64_at(e, PAGEFILE).ok_or_else(oob)?,
            read: u64_at(e, READ_BYTES).ok_or_else(oob)?,
            write: u64_at(e, WRITE_BYTES).ok_or_else(oob)?,
        });
        let next = u32_at(e, NEXT).ok_or_else(oob)? as usize;
        if next == 0 {
            return Ok(out);
        }
        if next < ENTRY {
            return Err(format!("process entry of {next} bytes is too small"));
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

/// Executa `NtQuerySystemInformation(SystemProcessInformation)` reaproveitando `buf` e retorna a
/// fatia de bytes válida.
fn query_raw_buf(buf: &mut Vec<u64>) -> Result<&[u8], String> {
    if buf.is_empty() {
        *buf = vec![0; (512 << 10) / 8];
    }
    loop {
        let bytes = buf.len() * 8;
        let mut need = 0u32;
        // SAFETY: buffer próprio de `bytes` bytes; `need` local.
        let st = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buf.as_mut_ptr().cast(),
                bytes as u32,
                &raw mut need,
            )
        };
        if st == STATUS_INFO_LENGTH_MISMATCH {
            // Folga para processos que surgem entre as duas chamadas.
            let want = (need as usize).max(bytes) + (64 << 10);
            if want > MAX_BUF {
                return Err(format!("process list needs {want} bytes"));
            }
            *buf = vec![0; want.div_ceil(8)];
            continue;
        }
        if st.is_err() {
            return Err(format!("NtQuerySystemInformation: 0x{:08X}", st.0));
        }
        let len = (need as usize).min(bytes);
        return Ok(crate::win::u64_bytes(buf, len));
    }
}

/// Um processo da lista atual (sem abrir o processo).
fn raw_of(pid: u32) -> Result<Option<Raw>, String> {
    let mut c = ProcCollector::new();
    Ok(c.query()?.into_iter().find(|r| r.pid == pid))
}

/// Nome atual do processo `pid`.
#[cfg(test)]
pub fn name_of(pid: u32) -> Result<Option<String>, String> {
    Ok(raw_of(pid)?.map(|r| r.name))
}

/// Nome e instante de criação (FILETIME) do processo `pid` agora.
pub fn identity_of(pid: u32) -> Result<Option<(String, u64)>, String> {
    Ok(raw_of(pid)?.map(|r| (r.name, r.create)))
}

/// Mapa `pid -> (nome, instante de criação)` da lista atual (uma única consulta ao kernel, sem
/// abrir nenhum processo). Usado para validar a identidade de vários processos em lote.
pub(super) fn identities_now() -> Result<HashMap<u32, (String, u64)>, String> {
    let mut c = ProcCollector::new();
    Ok(c.query()?
        .into_iter()
        .map(|r| (r.pid, (r.name, r.create)))
        .collect())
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
    pid <= 4 || CRITICAL.contains(&name.to_ascii_lowercase().as_str())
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
pub(super) fn private_ws_in_buf(buf: &mut Vec<u64>, pid: u32) -> Result<u64, String> {
    let b = query_raw_buf(buf)?;
    find_private_ws(b, pid)?.ok_or_else(|| format!("process {pid} not in the process list"))
}

#[cfg(test)]
pub(super) fn private_ws_of(pid: u32) -> Result<u64, String> {
    let mut buf = Vec::new();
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

/// Leitura anterior de um processo: (instante de criação, tempo de CPU, bytes lidos, gravados).
type Prev = (u64, u64, u64, u64);

pub(super) struct ProcCollector {
    /// Buffer reaproveitado (alinhado a 8: as entradas têm campos de 8 bytes).
    buf: Vec<u64>,
    prev: HashMap<u32, Prev>,
    /// Tempo do sistema e instante da leitura anterior.
    prev_sys: Option<(u64, Instant)>,
}

impl ProcCollector {
    pub(super) fn new() -> Self {
        Self {
            // Alocado na 1ª leitura (aba aberta) e liberado no `reset` (aba fechada).
            buf: Vec::new(),
            prev: HashMap::new(),
            prev_sys: None,
        }
    }

    /// Sem leitura anterior (a aba acabou de abrir): as taxas só existem a partir da 2ª.
    pub(super) fn primed(&self) -> bool {
        self.prev_sys.is_some()
    }

    /// Tempo desde a última leitura (`MAX` sem leitura).
    pub(super) fn since_last(&self) -> std::time::Duration {
        self.prev_sys
            .map_or(std::time::Duration::MAX, |(_, t)| t.elapsed())
    }

    /// Esquece as leituras (aba fechada: a próxima abertura começa do zero). Se `keep_buf` for
    /// `true` (jogo em foco precisando da RAM dele), reaproveita o buffer.
    pub(super) fn reset(&mut self, keep_buf: bool) {
        self.prev = HashMap::new();
        self.prev_sys = None;
        if !keep_buf {
            self.buf = Vec::new();
        }
    }

    /// Working set privado de `pid` reaproveitando o buffer (sem abrir o processo nem alocar
    /// nomes de todos os processos: seguro para anticheat). Usado na aba Geral para mostrar a RAM
    /// do jogo na barra da memória.
    pub(super) fn private_ws_cached(&mut self, pid: u32) -> Option<u64> {
        let b = query_raw_buf(&mut self.buf).ok()?;
        find_private_ws(b, pid).ok()?
    }

    fn query(&mut self) -> Result<Vec<Raw>, String> {
        let b = query_raw_buf(&mut self.buf)?;
        parse(b, b.as_ptr() as usize)
    }

    pub(super) fn read(&mut self) -> Metric<Vec<Proc>> {
        let raw = self.query().or_else(fail)?;
        let sys = system_time().or_else(fail)?;
        let now = Instant::now();
        let prev_sys = self.prev_sys.replace((sys, now));
        let mut next = HashMap::with_capacity(raw.len());
        let mut out = Vec::with_capacity(raw.len());
        for r in raw {
            next.insert(r.pid, (r.create, r.time, r.read, r.write));
            // O Idle (PID 0) não é processo: o tempo dele é o ocioso da máquina.
            if r.pid == 0 {
                continue;
            }
            let old = self.prev.get(&r.pid).filter(|p| p.0 == r.create);
            let (cpu, io_read, io_write) = match (old, prev_sys) {
                (Some(p), Some((s0, t0))) => {
                    let ds = sys.saturating_sub(s0);
                    let secs = now.duration_since(t0).as_secs_f64();
                    let cpu = if ds > 0 {
                        (r.time.saturating_sub(p.1) as f64 / ds as f64 * 100.0).clamp(0.0, 100.0)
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
                    (cpu, rate(r.read, p.2), rate(r.write, p.3))
                }
                _ => (0.0, 0.0, 0.0),
            };
            out.push(Proc {
                pid: r.pid,
                parent: r.parent,
                name: r.name,
                create: r.create,
                cpu,
                mem: r.mem,
                commit: r.commit,
                threads: r.threads,
                handles: r.handles,
                io_read,
                io_write,
            });
        }
        self.prev = next;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PID reaproveitado (instante de criação diferente): não herda o tempo do processo antigo.
    #[test]
    fn pid_reaproveitado_nao_herda_o_tempo() {
        let mut c = ProcCollector::new();
        c.read().expect("1ª leitura");
        let me = std::process::id();
        // O "antigo" dono do PID tinha tempo 0 e outro instante de criação.
        let (create, ..) = c.prev[&me];
        c.prev.insert(me, (create.wrapping_add(1), 0, 0, 0));
        std::thread::sleep(std::time::Duration::from_millis(50));
        let list = c.read().expect("2ª leitura");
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
        c.read().expect("1ª leitura");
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
        let list = c.read().expect("2ª leitura");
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
        assert!(!c.primed());
        c.read().expect("1ª leitura");
        assert!(c.primed());
        std::thread::sleep(std::time::Duration::from_millis(200));
        let list = c.read().expect("2ª leitura");
        let me = std::process::id();
        let p = list
            .iter()
            .find(|p| p.pid == me)
            .expect("o próprio processo");
        assert!(p.name.to_ascii_lowercase().contains("wintop"), "{}", p.name);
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
