//! CPU: nome, topologia, frequência, uso total e por processador lógico, parcela de kernel.

use std::time::Duration;

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Power::{
    CallNtPowerInformation, PROCESSOR_POWER_INFORMATION, ProcessorInformation,
};
use windows::Win32::System::ProcessStatus::PERFORMANCE_INFORMATION;
use windows::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, GetTickCount64, RelationAll,
};
use windows::Win32::System::Threading::{
    GetSystemTimes, IsProcessorFeaturePresent, PF_VIRT_FIRMWARE_ENABLED,
};

use crate::model::{Counts, Cpu, Metric, Topology, fail};
use crate::pdh::{PdhError, Query, Slot};
use crate::win::filetime;

/// Quantas coletas seguidas toleram um erro transitório de cálculo do PDH (`0x800007D6..D8`,
/// ex.: passo de relógio/NTP ou delta negativo numa amostra isolada) repetindo a última leitura
/// válida antes de exibir falha real.
const TRANSIENT_LIMIT: u8 = 3;

/// Um lógico para prender a thread (`SetThreadGroupAffinity`): grupo e máscara de um bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pin {
    pub group: u16,
    pub mask: u64,
}

/// Topologia da CPU e lógicos representativos por núcleo e por pacote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CpuTopologyInfo {
    pub topology: Topology,
    pub core_pins: Vec<Pin>,
    pub package_pins: Vec<Pin>,
}

/// Contador `\Processor Information(*)` com estado de suavização para NaN e erros transitórios.
struct CpuCounter {
    name: &'static str,
    slot: Slot,
    max: f64,
    last_per: Vec<f64>,
    last_total: Option<f64>,
    streak: u8,
    /// Logical instances of the last read, kept for its capacity (no allocation per read).
    scratch: Vec<((u32, u32), f64)>,
}

impl CpuCounter {
    fn new(name: &'static str, slot: Slot, max: f64) -> Self {
        Self {
            name,
            slot,
            max,
            last_per: Vec::new(),
            last_total: None,
            streak: 0,
            scratch: Vec::new(),
        }
    }

    fn read(
        &mut self,
        query: &Query,
        sampled: &Result<(), PdhError>,
    ) -> (Metric<f64>, Metric<Vec<f64>>) {
        let raw = match sampled {
            Err(e) => Err(e.clone()),
            Ok(()) => read_cpu_array(query, &self.slot, std::mem::take(&mut self.scratch)),
        };
        self.resolve(raw)
    }

    /// Extrai `(_Total, por_lógico)` de uma leitura de contador por processador do PDH.
    ///
    /// Em erros transitórios de cálculo diferencial do PDH (`0x800007D6..D8`, ex.: ajuste de
    /// relógio ou delta negativo numa amostra isolada), repete a última leitura válida por até
    /// `TRANSIENT_LIMIT` coletas seguidas (registrando em `debug.log`) antes de expor a falha. Se
    /// só `_Total` vier `NaN` numa coleta com lógicos válidos, calcula a média dos lógicos.
    fn resolve(&mut self, raw: Result<CpuArray, PdhError>) -> (Metric<f64>, Metric<Vec<f64>>) {
        match raw {
            Ok((total_raw, mut logical)) => {
                self.streak = 0;
                let per = per_logical_parsed(&mut logical, self.max, &mut self.last_per)
                    .map_or_else(|| fail("no instances"), Ok);
                logical.clear();
                self.scratch = logical;
                let total = match total_raw {
                    Some(v) if v.is_finite() => {
                        let clamped = v.clamp(0.0, self.max);
                        self.last_total = Some(clamped);
                        Ok(clamped)
                    }
                    // `_Total` veio com NaN mas os lógicos são válidos: usa a média (ou último).
                    Some(_) => {
                        let fallback = per
                            .as_ref()
                            .ok()
                            .filter(|v| !v.is_empty())
                            .map(|v| (v.iter().sum::<f64>() / v.len() as f64).clamp(0.0, self.max))
                            .or(self.last_total);
                        if let Some(v) = fallback {
                            crate::debug::debug_log!(
                                "cpu",
                                "PDH returned NaN for {} _Total; using {v:.1}",
                                self.name
                            );
                            self.last_total = Some(v);
                            Ok(v)
                        } else {
                            fail("no _Total instance")
                        }
                    }
                    None => fail("no _Total instance"),
                };
                (total, per)
            }
            Err(e) => {
                if e.is_transient_calc()
                    && !self.last_per.is_empty()
                    && self.streak < TRANSIENT_LIMIT
                {
                    self.streak += 1;
                    crate::debug::debug_log!(
                        "cpu",
                        "PDH transient error ({e}) on {}; kept last sample ({}/{TRANSIENT_LIMIT})",
                        self.name,
                        self.streak
                    );
                    let total = self.last_total.map_or_else(|| fail(e.message.clone()), Ok);
                    return (total, Ok(self.last_per.clone()));
                }
                (fail(e.message.clone()), fail(e.message))
            }
        }
    }
}

pub struct CpuCollector {
    query: Query,
    per: CpuCounter,
    per_kernel: CpuCounter,
    perf: CpuCounter,
    name: Metric<String>,
    topology: Metric<Topology>,
    base_mhz: Metric<u32>,
    virtualization: Metric<bool>,
    /// Último (idle, kernel, user) de `GetSystemTimes`.
    times: Option<(u64, u64, u64)>,
}

impl CpuCollector {
    pub fn new() -> Self {
        let query = Query::open();
        let per = CpuCounter::new(
            "usage",
            query.add(r"\Processor Information(*)\% Processor Time"),
            100.0,
        );
        let per_kernel = CpuCounter::new(
            "kernel",
            query.add(r"\Processor Information(*)\% Privileged Time"),
            100.0,
        );
        // Todas as instâncias: o `_Total` dá a média e cada lógico o próprio clock.
        let perf = CpuCounter::new(
            "perf",
            query.add(r"\Processor Information(*)\% Processor Performance"),
            PERF_MAX,
        );
        let topology = read_topology_info().map(|info| info.topology).or_else(fail);
        // Sem topologia, o número de lógicos vem do sistema (com 1, o buffer do
        // CallNtPowerInformation seria pequeno demais e a frequência cairia junto).
        let logical = topology.as_ref().map_or_else(
            |_| std::thread::available_parallelism().map_or(64, |n| n.get() as u32),
            |t| t.logical,
        );
        let base_mhz = base_mhz(logical);
        // SAFETY: sem pré-condições.
        let virt = unsafe { IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED) }.as_bool();
        Self {
            query,
            per,
            per_kernel,
            perf,
            name: cpu_name().map_or_else(|| fail("CPUID has no brand string leaf"), Ok),
            topology,
            base_mhz,
            virtualization: Ok(virt),
            times: None,
        }
    }

    /// `PdhCollectQueryData` desta consulta (chamado antes de `read`).
    pub fn sample(&mut self) -> Result<(), PdhError> {
        self.query.collect()
    }

    pub fn read(&mut self, perf_info: Result<&PERFORMANCE_INFORMATION, &String>) -> Cpu {
        let sampled = self.sample();
        // Um contador só: a instância `_Total` vem junto com as dos lógicos.
        let (usage, per_logical) = self.per.read(&self.query, &sampled);
        let (_, kernel_per_logical) = self.per_kernel.read(&self.query, &sampled);
        let kernel_per_logical = match (&per_logical, kernel_per_logical) {
            (Ok(u), Ok(k)) if u.len() != k.len() => fail("kernel instances differ from usage"),
            (_, k) => k,
        };
        // Clock efetivo = % Processor Performance × base (como o Task Manager); passa de 100%
        // com o turbo.
        let (perf_total, perf_per_logical) = self.perf.read(&self.query, &sampled);
        let to_mhz = |p: f64| -> Metric<f64> {
            self.base_mhz
                .as_ref()
                .map(|b| p / 100.0 * f64::from(*b))
                .map_err(Clone::clone)
        };
        let freq_mhz = perf_total.and_then(to_mhz);
        // In place: the perf vector becomes the clock vector.
        let freq_per_logical: Metric<Vec<f64>> = perf_per_logical.and_then(|mut v| {
            for x in &mut v {
                *x = to_mhz(*x)?;
            }
            Ok(v)
        });
        let freq_per_logical = match (&per_logical, freq_per_logical) {
            (Ok(u), Ok(f)) if u.len() != f.len() => fail("clock instances differ from usage"),
            (_, f) => f,
        };
        Cpu {
            name: self.name.clone(),
            topology: self.topology.clone(),
            base_mhz: self.base_mhz.clone(),
            virtualization: self.virtualization.clone(),
            usage,
            per_logical,
            kernel_per_logical,
            kernel: self.kernel_share(),
            freq_mhz,
            freq_per_logical,
            counts: perf_info.map_or_else(
                |e| fail(e.clone()),
                |p| {
                    Ok(Counts {
                        processes: p.ProcessCount,
                        threads: p.ThreadCount,
                        handles: p.HandleCount,
                    })
                },
            ),
            // SAFETY: sem pré-condições.
            uptime: Duration::from_millis(unsafe { GetTickCount64() }),
        }
    }

    /// Parcela de kernel desde a última chamada (o KernelTime inclui o IdleTime).
    fn kernel_share(&mut self) -> Metric<f64> {
        let (mut i, mut k, mut u) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: três FILETIME locais.
        let r = unsafe { GetSystemTimes(Some(&raw mut i), Some(&raw mut k), Some(&raw mut u)) };
        if let Err(e) = r {
            return fail(format!("GetSystemTimes: {e}"));
        }
        let now = (filetime(i), filetime(k), filetime(u));
        let prev = self.times.replace(now);
        let Some(prev) = prev else {
            return fail("waiting for a second sample");
        };
        kernel_share(prev, now).map_or_else(|| fail("no time elapsed since the last sample"), Ok)
    }
}

/// `(kernel - idle) / (kernel + user)` entre duas leituras `(idle, kernel, user)`, em %.
fn kernel_share(prev: (u64, u64, u64), now: (u64, u64, u64)) -> Option<f64> {
    let di = now.0.checked_sub(prev.0)?;
    let dk = now.1.checked_sub(prev.1)?;
    let du = now.2.checked_sub(prev.2)?;
    let total = dk.checked_add(du)?;
    (total > 0).then(|| (dk.saturating_sub(di) as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
}

/// Instâncias já decodificadas de um contador `\Processor Information(*)`: `(_Total, lógicos)`.
type CpuArray = (Option<f64>, Vec<((u32, u32), f64)>);

fn parse_logical(name: &str) -> Option<(u32, u32)> {
    let (g, n) = name.split_once(',')?;
    Some((g.parse().ok()?, n.parse().ok()?))
}

fn push_cpu_item(
    name: &str,
    val: f64,
    total: &mut Option<f64>,
    logical: &mut Vec<((u32, u32), f64)>,
) {
    if name == "_Total" {
        total.get_or_insert(val);
    } else if let Some(key) = parse_logical(name) {
        logical.push((key, val));
    }
}

/// Lê um contador `\Processor Information(*)` sem alocar `String` por instância, into `logical`
/// (an emptied buffer whose capacity is reused).
fn read_cpu_array(
    q: &Query,
    slot: &Slot,
    mut logical: Vec<((u32, u32), f64)>,
) -> Result<CpuArray, PdhError> {
    let mut total = None;
    logical.clear();
    q.for_each_array_all(slot, |name, val| {
        push_cpu_item(name, val, &mut total, &mut logical);
    })?;
    Ok((total, logical))
}

/// Teto do `% Processor Performance` (turbo passa de 100%; acima disto é contador corrompido).
const PERF_MAX: f64 = 1000.0;

/// Valores por lógico em 0..=`max`, ordenados por (grupo, número). Lógico sem dado válido
/// (NaN) repete o valor de `last` na mesma posição (ou 0); `last` guarda o resultado.
fn per_logical_parsed(
    v: &mut [((u32, u32), f64)],
    max: f64,
    last: &mut Vec<f64>,
) -> Option<Vec<f64>> {
    if v.is_empty() {
        return None;
    }
    v.sort_by_key(|(k, _)| *k);
    // Outra quantidade de lógicos (CPU ligada a quente): o histórico não vale mais.
    if last.len() != v.len() {
        last.clear();
    }
    let out: Vec<f64> = v
        .iter()
        .enumerate()
        .map(|(i, &(_, x))| {
            if x.is_nan() {
                let prev = last.get(i).copied().unwrap_or(0.0);
                crate::debug::debug_log!("cpu", "PDH returned NaN for logical {i}; kept {prev:.1}");
                prev
            } else {
                x.clamp(0.0, max)
            }
        })
        .collect();
    last.clone_from(&out);
    Some(out)
}

/// Nome do processador pelo CPUID (folhas 0x80000002-4).
fn cpu_name() -> Option<String> {
    use std::arch::x86_64::__cpuid;
    // CPUID existe em todo x86-64; a folha estendida máxima é conferida antes.
    let max = __cpuid(0x8000_0000).eax;
    if max < 0x8000_0004 {
        return None;
    }
    let mut bytes = Vec::with_capacity(48);
    for leaf in 0x8000_0002u32..=0x8000_0004 {
        let r = __cpuid(leaf);
        for reg in [r.eax, r.ebx, r.ecx, r.edx] {
            bytes.extend_from_slice(&reg.to_le_bytes());
        }
    }
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let s = String::from_utf8_lossy(&bytes[..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Frequência base (MHz) pelo `CallNtPowerInformation(ProcessorInformation)` (`MaxMhz`).
fn base_mhz(logical: u32) -> Metric<u32> {
    let n = logical.max(1) as usize;
    let mut buf = vec![PROCESSOR_POWER_INFORMATION::default(); n];
    let bytes = (n * size_of::<PROCESSOR_POWER_INFORMATION>()) as u32;
    // SAFETY: buffer local de `n` estruturas com o tamanho em bytes informado.
    let st = unsafe {
        CallNtPowerInformation(
            ProcessorInformation,
            None,
            0,
            Some(buf.as_mut_ptr().cast()),
            bytes,
        )
    };
    if st.is_err() {
        return fail(format!("CallNtPowerInformation: 0x{:08X}", st.0));
    }
    buf.iter()
        .map(|p| p.MaxMhz)
        .max()
        .filter(|&m| m > 0)
        .map_or_else(|| fail("CallNtPowerInformation returned no MaxMhz"), Ok)
}

pub(super) fn read_topology_info() -> Result<CpuTopologyInfo, String> {
    let mut len = 0u32;
    // SAFETY: primeira chamada só mede o buffer (falha com ERROR_INSUFFICIENT_BUFFER).
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationAll, None, &raw mut len) };
    if len == 0 {
        return Err("GetLogicalProcessorInformationEx returned no data".into());
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: buffer alinhado de `len` bytes.
    unsafe {
        GetLogicalProcessorInformationEx(RelationAll, Some(buf.as_mut_ptr().cast()), &raw mut len)
    }
    .map_err(|e| format!("GetLogicalProcessorInformationEx: {e}"))?;
    let bytes = crate::win::u64_bytes(&buf, len as usize);
    parse_topology_info(bytes).ok_or_else(|| "topology has no cores".into())
}

/// Percorre os registros `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX` (cabeçalho: relação u32,
/// tamanho u32; união no byte 8). Núcleo/pacote: `GroupCount` u16 em +30, `GroupMask[]` em +32
/// (`GROUP_AFFINITY` de 16 bytes: máscara u64, grupo u16). Cache: nível u8 em +8, tamanho u32 em +12.
pub(super) fn parse_topology_info(b: &[u8]) -> Option<CpuTopologyInfo> {
    const CORE: u32 = 0;
    const CACHE: u32 = 2;
    const PACKAGE: u32 = 3;
    let u32_at = |o: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            b.get(o..o.checked_add(4)?)?.try_into().ok()?,
        ))
    };
    let first_pin = |rec: &[u8]| -> Option<Pin> {
        let groups = u16::from_le_bytes(rec.get(30..32)?.try_into().ok()?);
        if groups == 0 {
            return None;
        }
        let mask = u64::from_le_bytes(rec.get(32..40)?.try_into().ok()?);
        let group = u16::from_le_bytes(rec.get(40..42)?.try_into().ok()?);
        (mask != 0).then(|| Pin {
            group,
            mask: 1 << mask.trailing_zeros(),
        })
    };
    let mut t = Topology::default();
    let (mut core_pins, mut package_pins) = (Vec::new(), Vec::new());
    let mut off = 0usize;
    while let (Some(rel), Some(size)) = (u32_at(off), u32_at(off.saturating_add(4))) {
        let size = size as usize;
        let Some(end) = off.checked_add(size).filter(|&e| size >= 8 && e <= b.len()) else {
            break;
        };
        let rec = &b[off..end];
        match rel {
            CORE => {
                t.cores += 1;
                let groups = usize::from(u16::from_le_bytes(rec.get(30..32)?.try_into().ok()?));
                for g in 0..groups {
                    let m = 32 + g * 16;
                    let mask = u64::from_le_bytes(rec.get(m..m + 8)?.try_into().ok()?);
                    t.logical += mask.count_ones();
                }
                if let Some(p) = first_pin(rec) {
                    core_pins.push(p);
                }
            }
            PACKAGE => {
                t.sockets += 1;
                if let Some(p) = first_pin(rec) {
                    package_pins.push(p);
                }
            }
            CACHE => {
                let level = *rec.get(8)?;
                let bytes = u64::from(u32::from_le_bytes(rec.get(12..16)?.try_into().ok()?));
                match level {
                    1 => t.l1 += bytes,
                    2 => t.l2 += bytes,
                    3 => t.l3 += bytes,
                    _ => {}
                }
            }
            _ => {}
        }
        off = end;
    }
    (t.cores > 0).then_some(CpuTopologyInfo {
        topology: t,
        core_pins,
        package_pins,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Carga conhecida por lógico: K threads presas (afinidade) nos lógicos 0..K ocupadas o
    /// tempo todo aparecem nesses lógicos, na ordem do coletor, e no total (~K/N).
    #[test]
    #[ignore = "mede carga real: rodar sozinho (--test-threads=1)"]
    fn carga_presa_nos_logicos() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask};
        const K: usize = 4;
        let stop = Arc::new(AtomicBool::new(false));
        let threads: Vec<_> = (0..K)
            .map(|k| {
                let s = Arc::clone(&stop);
                std::thread::spawn(move || {
                    // SAFETY: pseudo-handle da própria thread; máscara de um lógico do grupo 0.
                    unsafe { SetThreadAffinityMask(GetCurrentThread(), 1 << k) };
                    let mut x = 0u64;
                    while !s.load(Ordering::Relaxed) {
                        x = std::hint::black_box(x.wrapping_add(1));
                    }
                })
            })
            .collect();
        let mut c = CpuCollector::new();
        let pi = super::super::perf_info();
        let _ = c.read(pi.as_ref());
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let pi = super::super::perf_info();
        let cpu = c.read(pi.as_ref());
        stop.store(true, Ordering::Relaxed);
        for t in threads {
            t.join().expect("thread");
        }
        let per = cpu.per_logical.expect("por lógico");
        let n = per.len() as f64;
        let total = cpu.usage.expect("total");
        println!(
            "lógicos 0..{K}: {:?}; total {total:.1}% (mín. {:.1}%)",
            &per[..K],
            100.0 * K as f64 / n
        );
        assert!(per[..K].iter().all(|v| *v > 85.0), "{per:?}");
        assert!(total >= 100.0 * K as f64 / n * 0.9, "{total}");
    }

    fn parse_items(items: &[(&str, f64)]) -> CpuArray {
        let mut total = None;
        let mut logical = Vec::new();
        for &(n, v) in items {
            push_cpu_item(n, v, &mut total, &mut logical);
        }
        (total, logical)
    }

    #[test]
    fn ordem_por_grupo_e_numero() {
        let items = [
            ("0,10", 5.0),
            ("_Total", 50.0),
            ("0,2", 120.0),
            ("1,0", 7.0),
            ("0,_Total", 3.0),
        ];
        let mut c = CpuCounter::new("usage", Err(PdhError::other("unused")), 100.0);
        assert_eq!(
            c.resolve(Ok(parse_items(&items))).1,
            Ok(vec![100.0, 5.0, 7.0])
        );
        assert!(c.resolve(Ok(parse_items(&[]))).1.is_err());
    }

    /// Um lógico sem dado válido numa coleta (o PDH devolve NaN para ele) continua na lista, na
    /// mesma posição, com o último valor: a lista não encolhe (o que desalinhava uso, kernel e
    /// clock e recriava a grade de gráficos).
    #[test]
    fn logico_sem_dado_mantem_a_posicao() {
        let make = |v: [f64; 3]| -> CpuArray {
            parse_items(&[("0,0", v[0]), ("0,1", v[1]), ("0,2", v[2])])
        };
        let mut c = CpuCounter::new("usage", Err(PdhError::other("unused")), 100.0);
        assert_eq!(
            c.resolve(Ok(make([10.0, 20.0, 30.0]))).1,
            Ok(vec![10.0, 20.0, 30.0])
        );
        assert_eq!(
            c.resolve(Ok(make([11.0, f64::NAN, 31.0]))).1,
            Ok(vec![11.0, 20.0, 31.0])
        );
        assert_eq!(
            c.resolve(Ok(make([12.0, 22.0, 32.0]))).1,
            Ok(vec![12.0, 22.0, 32.0])
        );
        // Sem valor anterior (1ª coleta): 0.
        let mut fresh = CpuCounter::new("usage", Err(PdhError::other("unused")), 100.0);
        assert_eq!(
            fresh.resolve(Ok(make([f64::NAN, 5.0, 6.0]))).1,
            Ok(vec![0.0, 5.0, 6.0])
        );
    }

    #[test]
    fn erro_transitorio_do_pdh_mantem_ultima_leitura_ate_o_limite() {
        let mut c = CpuCounter::new("usage", Err(PdhError::other("unused")), 100.0);
        let ok_items = || {
            Ok(parse_items(&[
                ("_Total", 25.0),
                ("0,0", 20.0),
                ("0,1", 30.0),
            ]))
        };
        let (u, p) = c.resolve(ok_items());
        assert_eq!(u, Ok(25.0));
        assert_eq!(p, Ok(vec![20.0, 30.0]));
        assert_eq!(c.streak, 0);

        // Até TRANSIENT_LIMIT falhas transitórias seguidas (0x800007D6..D8) repetem a última leitura.
        let transient =
            PdhError::from_code(windows::Win32::System::Performance::PDH_CALC_NEGATIVE_DENOMINATOR);
        for expected in 1..=TRANSIENT_LIMIT {
            let (u, p) = c.resolve(Err(transient.clone()));
            assert_eq!(u, Ok(25.0));
            assert_eq!(p, Ok(vec![20.0, 30.0]));
            assert_eq!(c.streak, expected);
        }
        // Acima do limite, a falha aparece normalmente.
        let (u, p) = c.resolve(Err(transient));
        assert!(u.is_err());
        assert!(p.is_err());

        // Leitura boa zera a contagem; erro não-transitório aparece imediatamente.
        let _ = c.resolve(ok_items());
        assert_eq!(c.streak, 0);
        let (u, p) = c.resolve(Err(PdhError::from_code(
            windows::Win32::System::Performance::PDH_CSTATUS_NO_OBJECT,
        )));
        assert!(u.is_err());
        assert!(p.is_err());

        // Só `_Total` em NaN usa a média dos lógicos válidos.
        let (u, p) = c.resolve(Ok(parse_items(&[
            ("_Total", f64::NAN),
            ("0,0", 10.0),
            ("0,1", 50.0),
        ])));
        assert_eq!(u, Ok(30.0));
        assert_eq!(p, Ok(vec![10.0, 50.0]));
    }

    #[test]
    fn parcela_de_kernel() {
        // 100 de kernel (60 ociosos) + 100 de usuário: (100 - 60) / 200 = 20%.
        assert_eq!(kernel_share((0, 0, 0), (60, 100, 100)), Some(20.0));
        assert_eq!(kernel_share((0, 0, 0), (0, 0, 0)), None);
        assert_eq!(kernel_share((5, 0, 0), (0, 0, 0)), None);
    }

    fn record(rel: u32, size: usize, fill: impl FnOnce(&mut [u8])) -> Vec<u8> {
        let mut r = vec![0u8; size];
        r[..4].copy_from_slice(&rel.to_le_bytes());
        r[4..8].copy_from_slice(&(size as u32).to_le_bytes());
        fill(&mut r);
        r
    }

    /// Tempos do sistema e instâncias do PDH quaisquer: participação do kernel e uso por lógico
    /// sempre em 0..=100 (NaN do PDH vira 0; contadores que estouram, "sem amostra").
    #[test]
    fn fuzz_kernel_e_uso_por_logico() {
        let t = |v: [u64; 6]| -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() };
        let seed = t([100, 500, 300, 150, 900, 700]);
        crate::fuzz::run("kernel", &[seed], 48, |_, b| {
            let mut v = [0u64; 6];
            for (i, c) in b.as_chunks::<8>().0.iter().take(6).enumerate() {
                v[i] = u64::from_le_bytes(*c);
            }
            if let Some(k) = kernel_share((v[0], v[1], v[2]), (v[3], v[4], v[5])) {
                assert!((0.0..=100.0).contains(&k));
            }
        });
        crate::fuzz::run_text("uso_por_logico", &["0,15", "1,63", "_Total"], 64, |name| {
            let mut c = CpuCounter::new("usage", Err(PdhError::other("unused")), 100.0);
            for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 42.0] {
                let u = c
                    .resolve(Ok(parse_items(&[(name, v), ("0,0", v)])))
                    .1
                    .expect("0,0 é válido");
                assert!(u.iter().all(|x| (0.0..=100.0).contains(x)));
            }
        });
    }

    #[test]
    fn fuzz_topologia() {
        let mut b = record(3, 48, |_| {});
        b.extend(record(0, 48, |r| {
            r[30..32].copy_from_slice(&1u16.to_le_bytes());
            r[32..40].copy_from_slice(&0xFFu64.to_le_bytes());
        }));
        b.extend(record(2, 48, |r| r[8] = 2));
        crate::fuzz::run("topologia", &[b], 4096, |_, b| {
            if let Some(info) = parse_topology_info(b) {
                // Cada núcleo ocupa pelo menos um registro de 8 bytes.
                assert!(info.topology.cores > 0 && info.topology.cores as usize <= b.len() / 8);
                assert!(
                    info.core_pins
                        .iter()
                        .chain(&info.package_pins)
                        .all(|p| p.mask.count_ones() == 1)
                );
            }
        });
    }

    #[test]
    fn topologia_sintetica() {
        let mut b = Vec::new();
        b.extend(record(3, 48, |r| {
            r[30..32].copy_from_slice(&1u16.to_le_bytes());
            r[32..40].copy_from_slice(&0xFFu64.to_le_bytes());
            r[40..42].copy_from_slice(&0u16.to_le_bytes());
        }));
        for (mask, group) in [(0b1100u64, 0u16), (1u64 << 40, 1u16)] {
            b.extend(record(0, 48, |r| {
                r[30..32].copy_from_slice(&1u16.to_le_bytes());
                r[32..40].copy_from_slice(&mask.to_le_bytes());
                r[40..42].copy_from_slice(&group.to_le_bytes());
            }));
        }
        b.extend(record(2, 48, |r| {
            r[8] = 3;
            r[12..16].copy_from_slice(&(32u32 << 20).to_le_bytes());
        }));
        let info = parse_topology_info(&b).expect("topologia");
        assert_eq!(
            info.topology,
            Topology {
                sockets: 1,
                cores: 2,
                logical: 3,
                l1: 0,
                l2: 0,
                l3: 32 << 20
            }
        );
        assert_eq!(
            info.core_pins,
            vec![
                Pin {
                    group: 0,
                    mask: 0b100
                },
                Pin {
                    group: 1,
                    mask: 1 << 40
                }
            ]
        );
        assert_eq!(info.package_pins, vec![Pin { group: 0, mask: 1 }]);
        // Registro truncado ou tamanho zero não trava nem lê fora.
        assert!(parse_topology_info(&b[..50]).is_none());
        let mut zero = record(0, 48, |_| {});
        zero[4..8].copy_from_slice(&0u32.to_le_bytes());
        assert!(parse_topology_info(&zero).is_none());
    }

    #[test]
    fn topologia_real() {
        let info = read_topology_info().expect("topologia desta máquina");
        let t = info.topology;
        assert!(
            t.cores >= 1 && t.logical >= t.cores && t.sockets >= 1,
            "{t:?}"
        );
        assert!(!info.core_pins.is_empty() && !info.package_pins.is_empty());
    }
}
