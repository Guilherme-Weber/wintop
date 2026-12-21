//! VRAM por categoria (como o gputaskman): quanto da memória dedicada da GPU está com processos
//! de compute, apps, o compositor (DWM), navegadores, o sistema, o kernel/driver, e o livre.
//!
//! - Por processo: PDH `\GPU Process Memory(*)\Local Usage` (instâncias
//!   `pid_<PID>_luid_<LUID>_phys_N`); o NVML não tem VRAM por processo no WDDM.
//! - Nomes pelo snapshot do Toolhelp (não abre nenhum processo: nada de handle no jogo, regra do
//!   anticheat).
//! - Sem categoria "compute": no WDDM o NVML lista os mesmos processos como gráficos e compute
//!   (medido: 29 e 29), e descobrir o CUDA exigiria ler os módulos de cada processo (proibido no
//!   jogo). O jogo do RTSS é separado como "game" pela interface, que sabe o PID dele.
//! - "kernel": a VRAM dedicada do adaptador menos a soma dos processos (driver, superfícies sem
//!   dono). "free": total menos a dedicada usada.

use std::collections::HashMap;

use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

use super::gpu_engine::Engines;
use crate::model::{GpuProc, Metric, Missing, VramBreakdown, VramKind, VramProc, fail};
use crate::pdh::{Query, Slot};
use crate::win::{from_wide, own, starts_with_ignore_ascii_case};

const BROWSERS: &[&str] = &[
    "firefox.exe",
    "chrome.exe",
    "msedge.exe",
    "msedgewebview2.exe",
    "brave.exe",
    "opera.exe",
    "vivaldi.exe",
];
const SYSTEM: &[&str] = &[
    "system",
    "csrss.exe",
    "winlogon.exe",
    "wininit.exe",
    "services.exe",
    "lsass.exe",
    "svchost.exe",
    "fontdrvhost.exe",
    "smss.exe",
    "registry",
];

/// Categoria de um processo pelo nome.
pub(super) fn classify(name: &str, pid: u32) -> VramKind {
    if name.eq_ignore_ascii_case("dwm.exe") {
        VramKind::Compositor
    } else if BROWSERS.iter().any(|b| name.eq_ignore_ascii_case(b)) {
        VramKind::Browser
    } else if SYSTEM.iter().any(|s| name.eq_ignore_ascii_case(s)) || pid <= 4 {
        VramKind::System
    } else {
        VramKind::App
    }
}

/// `pid_1234_luid_..._phys_0` → (1234, "luid_..._phys_0").
fn parse_instance(name: &str) -> Option<(u32, &str)> {
    let rest = name.strip_prefix("pid_")?;
    let (pid, luid) = rest.split_once('_')?;
    Some((pid.parse().ok()?, luid))
}

/// PID → nome do executável, pelo snapshot do Toolhelp.
pub(super) fn process_names() -> HashMap<u32, String> {
    let mut out = HashMap::new();
    #[expect(
        clippy::disallowed_methods,
        reason = "snapshot de processos (não de módulos): não abre processo nenhum"
    )]
    // SAFETY: snapshot de processos (não abre nenhum processo); o handle passa a ter dono.
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return out;
    };
    // SAFETY: CreateToolhelp32Snapshot teve sucesso; handle válido e sem outro dono.
    let snap = unsafe { own(snap) };
    let h =
        windows::Win32::Foundation::HANDLE(std::os::windows::io::AsRawHandle::as_raw_handle(&snap));
    let mut e = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: estrutura local com dwSize preenchido.
    let mut ok = unsafe { Process32FirstW(h, &raw mut e) }.is_ok();
    while ok {
        out.insert(
            e.th32ProcessID,
            crate::win::printable(&from_wide(&e.szExeFile)),
        );
        // SAFETY: idem.
        ok = unsafe { Process32NextW(h, &raw mut e) }.is_ok();
    }
    out
}

/// PID → name: the process list just read (borrowed, no `String` copies) or the collector's
/// Toolhelp cache.
pub(super) trait NameLookup {
    fn name_of(&self, pid: u32) -> Option<&str>;
}

impl NameLookup for HashMap<u32, String> {
    fn name_of(&self, pid: u32) -> Option<&str> {
        self.get(&pid).map(String::as_str)
    }
}

impl NameLookup for HashMap<u32, &str> {
    fn name_of(&self, pid: u32) -> Option<&str> {
        self.get(&pid).copied()
    }
}

fn name_or_pid(names: &(impl NameLookup + ?Sized), pid: u32) -> String {
    names
        .name_of(pid)
        .map_or_else(|| format!("pid {pid}"), str::to_owned)
}

fn sum_values(m: &HashMap<u32, u64>) -> u64 {
    m.values().fold(0u64, |a, &v| a.saturating_add(v))
}

/// iGPU/UMA: the WDDM groups dedicated + shared in the local segment (`non_local == 0` and
/// `local_sum > dedicated_sum`), so `Dedicated Usage` separates the dedicated VRAM. In dGPUs
/// `Local Usage` measures only resident VRAM (≤ `Dedicated Usage`). Decided once per adapter
/// and cycle, from the same reads the bars and the GPU tab use.
fn is_uma(
    local: Option<&HashMap<u32, u64>>,
    dedicated: Option<&HashMap<u32, u64>>,
    non_local_sum: u64,
) -> bool {
    match (local, dedicated) {
        (Some(l), Some(d)) => non_local_sum == 0 && sum_values(l) > sum_values(d),
        _ => false,
    }
}

/// Monta o detalhamento a partir das leituras (separado para teste).
pub(super) fn breakdown(
    per_process: &[(u32, u64)],
    adapter_used: u64,
    total: u64,
    names: &(impl NameLookup + ?Sized),
) -> VramBreakdown {
    let mut processes: Vec<VramProc> = per_process
        .iter()
        .filter(|(_, b)| *b > 0)
        .map(|&(pid, local)| {
            let name = name_or_pid(names, pid);
            let kind = classify(&name, pid);
            VramProc {
                pid,
                name,
                local,
                kind,
            }
        })
        .collect();
    processes.sort_by_key(|p| std::cmp::Reverse(p.local));
    let sum = |k: VramKind| -> u64 {
        processes
            .iter()
            .filter(|p| p.kind == k)
            .fold(0u64, |a, p| a.saturating_add(p.local))
    };
    let by_process = processes
        .iter()
        .fold(0u64, |a, p| a.saturating_add(p.local));
    let mut segments: Vec<(VramKind, u64)> = [
        VramKind::App,
        VramKind::Compositor,
        VramKind::Browser,
        VramKind::System,
    ]
    .into_iter()
    .map(|k| (k, sum(k)))
    .collect();
    segments.push((VramKind::Kernel, adapter_used.saturating_sub(by_process)));
    segments.push((
        VramKind::Free,
        total.saturating_sub(adapter_used.max(by_process)),
    ));
    VramBreakdown {
        total,
        used: adapter_used.max(by_process),
        segments,
        processes,
    }
}

/// VRAM de um processo em bytes: local (ou dedicada em UMA), não local (ou compartilhada em UMA),
/// confirmada e paginada opcional pré-calculada.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ProcMem {
    local: u64,
    non_local: u64,
    committed: u64,
    paged_override: Option<u64>,
}

/// Monta a memória por processo para a aba GPU: em dGPUs usa `Local`/`Non Local`; em iGPUs/UMA
/// (`is_uma`), separa `Dedicated` e `Shared` nas duas colunas preservando o cálculo exato de
/// `paged` a partir de `committed - wddm_local`.
fn build_proc_mem(
    local: &HashMap<u32, u64>,
    non_local: &HashMap<u32, u64>,
    committed: &HashMap<u32, u64>,
    dedicated: Option<&HashMap<u32, u64>>,
    shared: Option<&HashMap<u32, u64>>,
    uma: bool,
) -> HashMap<u32, ProcMem> {
    let mut out: HashMap<u32, ProcMem> = HashMap::new();
    for (&pid, &v) in local {
        out.entry(pid).or_default().local = v;
    }
    for (&pid, &v) in non_local {
        out.entry(pid).or_default().non_local = v;
    }
    for (&pid, &v) in committed {
        out.entry(pid).or_default().committed = v;
    }
    if uma && let (Some(ded), Some(shr)) = (dedicated, shared) {
        for &pid in ded.keys().chain(shr.keys()) {
            out.entry(pid).or_default();
        }
        for (&pid, entry) in &mut out {
            let wddm_local = entry.local;
            let wddm_non_local = entry.non_local;
            entry.paged_override = Some(
                entry
                    .committed
                    .saturating_sub(wddm_local)
                    .saturating_sub(wddm_non_local),
            );
            entry.local = ded.get(&pid).copied().unwrap_or(0);
            entry.non_local = shr.get(&pid).copied().unwrap_or(0);
        }
    }
    out
}

/// Resultado completo da memória de um adaptador (dedicada, compartilhada e processos da aba GPU).
pub(super) struct AdapterMemory {
    pub dedicated: Metric<VramBreakdown>,
    pub shared: Metric<VramBreakdown>,
    pub procs: Option<Metric<Vec<GpuProc>>>,
    pub lost_adapter: bool,
}

/// Junta a VRAM por processo e as engines: um processo entra se tem VRAM ou engine em uso.
fn gpu_procs(
    mem: &HashMap<u32, ProcMem>,
    engines: Result<&Engines, &Missing>,
    names: &(impl NameLookup + ?Sized),
) -> Vec<GpuProc> {
    let mut pids: Vec<u32> = mem.keys().copied().collect();
    if let Ok(e) = engines {
        pids.extend(e.keys().copied());
    }
    pids.sort_unstable();
    pids.dedup();
    pids.into_iter()
        .map(|pid| {
            let m = mem.get(&pid).copied().unwrap_or_default();
            GpuProc {
                pid,
                name: name_or_pid(names, pid),
                local: m.local,
                non_local: m.non_local,
                committed: m.committed,
                paged_override: m.paged_override,
                engines: match engines {
                    Ok(e) => Ok(e.get(&pid).cloned().unwrap_or_default()),
                    Err(err) => Err(err.clone()),
                },
            }
        })
        .filter(|p| {
            p.local + p.non_local + p.committed > 0
                || p.engines
                    .as_ref()
                    .is_ok_and(|e| e.iter().any(|(_, v)| *v > 0.0))
        })
        .collect()
}

/// Coletor (thread lenta): uma consulta PDH com o uso dedicado e compartilhado por processo e do
/// adaptador. A não local e a confirmada só são lidas com a aba GPU visível (mesmo objeto PDH da
/// local: a coleta custa o mesmo).
pub(super) struct VramCollector {
    query: Query,
    /// Dedicada por processo (`\GPU Process Memory(*)\Dedicated Usage`): em dGPU coincide com
    /// `Local Usage`; em iGPU/UMA separa a VRAM dedicada da RAM compartilhada.
    dedicated: Slot,
    local: Slot,
    shared: Slot,
    non_local: Slot,
    committed: Slot,
    adapter: Slot,
    adapter_shared: Slot,
    /// PID → nome, relido pelo Toolhelp só quando aparece um PID desconhecido com VRAM.
    names: HashMap<u32, String>,
    /// PIDs que o último snapshot não achou (processo que já saiu, instância do PDH atrasada):
    /// não disparam um snapshot novo a cada ciclo.
    unnamed: std::collections::HashSet<u32>,
    /// PIDs pedidos neste ciclo (todas as GPUs): o resto sai do cache no próximo `begin_cycle`,
    /// e um PID que some e volta (possivelmente outro processo) é relido.
    seen: std::collections::HashSet<u32>,
}

impl VramCollector {
    pub(super) fn new() -> Self {
        let query = Query::open();
        let dedicated = query.add(r"\GPU Process Memory(*)\Dedicated Usage");
        let local = query.add(r"\GPU Process Memory(*)\Local Usage");
        let shared = query.add(r"\GPU Process Memory(*)\Shared Usage");
        let non_local = query.add(r"\GPU Process Memory(*)\Non Local Usage");
        let committed = query.add(r"\GPU Process Memory(*)\Total Committed");
        let adapter = query.add(r"\GPU Adapter Memory(*)\Dedicated Usage");
        let adapter_shared = query.add(r"\GPU Adapter Memory(*)\Shared Usage");
        Self {
            query,
            dedicated,
            local,
            shared,
            non_local,
            committed,
            adapter,
            adapter_shared,
            names: HashMap::new(),
            unnamed: std::collections::HashSet::new(),
            seen: std::collections::HashSet::new(),
        }
    }

    /// Soma por PID de um contador de processo, só das instâncias do adaptador.
    fn per_process(&self, slot: &Slot, luid: &str) -> Result<HashMap<u32, u64>, String> {
        let mut out: HashMap<u32, u64> = HashMap::new();
        self.query
            .for_each_array(slot, |name, v| {
                if let Some((pid, rest)) = parse_instance(name)
                    && starts_with_ignore_ascii_case(rest, luid)
                {
                    // `as` satura (NaN = 0); a soma também, com valores corrompidos do PDH.
                    let e = out.entry(pid).or_default();
                    *e = e.saturating_add(v as u64);
                }
            })
            .map_err(String::from)?;
        Ok(out)
    }

    /// Cache de nomes para os PIDs dados: relê o Toolhelp se algum é novo, e guarda só esses
    /// (um PID que sai do conjunto e volta, possivelmente outro processo, é relido).
    fn refresh_names(&mut self, pids: impl Iterator<Item = u32>) {
        let pids: Vec<u32> = pids.collect();
        self.seen.extend(&pids);
        let new: Vec<u32> = pids
            .into_iter()
            .filter(|p| !self.names.contains_key(p) && !self.unnamed.contains(p))
            .collect();
        if new.is_empty() {
            return;
        }
        let all = process_names();
        for p in new {
            match all.get(&p) {
                Some(n) => {
                    self.names.insert(p, n.clone());
                }
                None => {
                    self.unnamed.insert(p);
                }
            }
        }
    }

    /// Reads each per-process counter of the adapter once (the bars and the GPU tab share them;
    /// `Total Committed` only with the tab).
    fn read_maps(&self, luid: &str, detail: bool) -> ProcMaps {
        let local = self.per_process(&self.local, luid);
        let dedicated = self.per_process(&self.dedicated, luid).ok();
        let non_local = self.per_process(&self.non_local, luid);
        let shared = self.per_process(&self.shared, luid);
        let committed = detail.then(|| self.per_process(&self.committed, luid));
        let uma = is_uma(
            local.as_ref().ok(),
            dedicated.as_ref(),
            non_local.as_ref().map_or(0, sum_values),
        );
        ProcMaps {
            local,
            dedicated,
            non_local,
            shared,
            committed,
            uma,
        }
    }

    /// VRAM local, não local e confirmada por PID (aba GPU), da coleta feita pelo `begin_cycle`.
    /// Em iGPUs/UMA, separa `Dedicated` e `Shared` mantendo `paged` exato via
    /// `committed - wddm_local`.
    fn per_process_detail(m: &ProcMaps) -> Result<HashMap<u32, ProcMem>, String> {
        let local = m.local.as_ref().map_err(Clone::clone)?;
        let non_local = m.non_local.as_ref().map_err(Clone::clone)?;
        let committed = match &m.committed {
            Some(c) => c.as_ref().map_err(Clone::clone)?,
            None => return Err("GPU process memory was not read".into()),
        };
        Ok(build_proc_mem(
            local,
            non_local,
            committed,
            m.dedicated.as_ref(),
            m.shared.as_ref().ok(),
            m.uma,
        ))
    }

    /// Coleta a consulta (uma vez por ciclo, antes das leituras de cada GPU) e esquece os nomes
    /// de PIDs que não apareceram no ciclo anterior.
    pub(super) fn begin_cycle(&mut self) -> Result<(), String> {
        let seen = std::mem::take(&mut self.seen);
        self.names.retain(|p, _| seen.contains(p));
        self.unnamed.retain(|p| seen.contains(p));
        self.query.collect().map_err(String::from)
    }

    /// Lê VRAM dedicada, compartilhada e (com a aba GPU visível) a lista de processos de um
    /// adaptador, informando explicitamente se a instância PDH do LUID sumiu.
    pub(super) fn read_adapter(
        &mut self,
        adapter: &Metric<(String, u64)>,
        total: Metric<u64>,
        collected: &Result<(), String>,
        engines: Option<Result<&Engines, &Missing>>,
        external_names: Option<&HashMap<u32, &str>>,
    ) -> AdapterMemory {
        // Adapter failure first, then the PDH collection (the same order as each metric's cause).
        let maps: Result<(&str, ProcMaps), Missing> = match (adapter, collected) {
            (Ok((l, _)), Ok(())) => Ok((l.as_str(), self.read_maps(l, engines.is_some()))),
            (Err(e), _) => Err(e.clone()),
            (_, Err(e)) => Err(Missing::Fail(e.clone().into())),
        };
        let (dedicated, lost_ded) = match (adapter, total, &maps) {
            (Err(e), _, _) => (Err(e.clone()), false),
            (_, Err(e), _) => (Err(e), false),
            (_, _, Err(e)) => (Err(e.clone()), false),
            (_, Ok(t), Ok((l, m))) => self.read_kind(false, l, t, m, external_names),
        };
        let (shared, lost_shr) = match (adapter, &maps) {
            (Ok((_, shared_total)), Ok((l, m))) => {
                self.read_kind(true, l, *shared_total, m, external_names)
            }
            (_, Err(e)) => (Err(e.clone()), false),
            (Err(e), _) => (Err(e.clone()), false),
        };
        let procs = engines.map(|eng| {
            let (_, m) = maps.as_ref().map_err(Clone::clone)?;
            // LUID trocado (reset): a lista vazia esconderia a causa.
            if lost_ded {
                return fail(super::gpu::NO_PDH_INSTANCE);
            }
            let mem = Self::per_process_detail(m).or_else(fail)?;
            let list = if let Some(names) = external_names {
                gpu_procs(&mem, eng, names)
            } else {
                // Sem a lista de processos: o cache cobre os PIDs desta lista.
                let engine_pids: Vec<u32> = eng.map_or_default(|e| e.keys().copied().collect());
                self.refresh_names(mem.keys().copied().chain(engine_pids));
                gpu_procs(&mem, eng, &self.names)
            };
            // Engines em falha e nenhum processo com VRAM: a lista vazia esconderia a causa.
            match eng {
                Err(e) if list.is_empty() => Err(e.clone()),
                _ => Ok(list),
            }
        });
        AdapterMemory {
            dedicated,
            shared,
            procs,
            lost_adapter: lost_ded || lost_shr,
        }
    }

    fn read_kind(
        &mut self,
        is_shared: bool,
        luid: &str,
        total: u64,
        maps: &ProcMaps,
        names: Option<&HashMap<u32, &str>>,
    ) -> (Metric<VramBreakdown>, bool) {
        let per_process = if is_shared {
            match &maps.shared {
                Ok(p) => p,
                Err(e) => return (fail(e.clone()), false),
            }
        } else {
            let local = match &maps.local {
                Ok(p) => p,
                Err(e) => return (fail(e.clone()), false),
            };
            match &maps.dedicated {
                Some(d) if maps.uma => d,
                _ => local,
            }
        };
        if names.is_none() {
            // Só os PIDs que de fato usam memória (os de 0 bytes nem aparecem na barra).
            self.refresh_names(per_process.iter().filter(|(_, v)| **v > 0).map(|(p, _)| *p));
        }
        let names: &dyn NameLookup = match names {
            Some(n) => n,
            None => &self.names,
        };
        let adapter_slot = if is_shared {
            &self.adapter_shared
        } else {
            &self.adapter
        };
        let mut hit = false;
        let mut adapter_used = 0u64;
        if let Err(e) = self.query.for_each_array(adapter_slot, |name, v| {
            if starts_with_ignore_ascii_case(name, luid) {
                hit = true;
                adapter_used = adapter_used.saturating_add(v as u64);
            }
        }) {
            return (fail(e), false);
        }
        if !hit {
            return (fail(super::gpu::NO_PDH_INSTANCE), true);
        }
        let list: Vec<(u32, u64)> = per_process.iter().map(|(&p, &v)| (p, v)).collect();
        (Ok(breakdown(&list, adapter_used, total, names)), false)
    }
}

/// Per-process counters of one adapter in this cycle.
struct ProcMaps {
    local: Result<HashMap<u32, u64>, String>,
    /// `None` = not read (the local map stands in).
    dedicated: Option<HashMap<u32, u64>>,
    non_local: Result<HashMap<u32, u64>, String>,
    shared: Result<HashMap<u32, u64>, String>,
    /// Only with the GPU tab visible.
    committed: Option<Result<HashMap<u32, u64>, String>>,
    uma: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Instâncias e valores quaisquer do PDH: o detalhamento não estoura e fecha a conta.
    #[test]
    fn fuzz_instancias_e_detalhamento() {
        crate::fuzz::run_text(
            "vram_instancia",
            &["pid_1234_luid_0x0_0xd1e1_phys_0"],
            128,
            |n| {
                if let Some((_, luid)) = parse_instance(n) {
                    assert!(n.ends_with(luid));
                }
            },
        );
        crate::fuzz::run("vram_detalhamento", &[vec![0u8; 64]], 256, |r, b| {
            let words: Vec<u64> = b
                .as_chunks::<8>()
                .0
                .iter()
                .map(|c| u64::from_le_bytes(*c))
                .collect();
            let per: Vec<(u32, u64)> = words
                .iter()
                .enumerate()
                .map(|(i, &v)| (i as u32 % 4, v))
                .collect();
            let (used, total) = (r.edge_u64(), r.edge_u64());
            let names = HashMap::from([(0, "dwm.exe".to_string()), (1, "game.exe".to_string())]);
            let d = breakdown(&per, used, total, &names);
            assert!(d.used >= used);
            let seg = d
                .segments
                .iter()
                .fold(0u64, |a, (_, v)| a.saturating_add(*v));
            // Sem saturação nas somas, a conta fecha: processos + kernel + livre = maior entre
            // o uso e o total.
            if seg < u64::MAX {
                assert_eq!(seg, d.used.max(total));
            }
        });
    }

    #[test]
    fn instancia_por_processo() {
        assert_eq!(
            parse_instance("pid_14300_luid_0x00000000_0x0000dd01_phys_0"),
            Some((14300, "luid_0x00000000_0x0000dd01_phys_0"))
        );
        assert_eq!(parse_instance("luid_0x0_phys_0"), None);
    }

    #[test]
    fn categorias() {
        assert_eq!(classify("dwm.exe", 1784), VramKind::Compositor);
        assert_eq!(classify("Firefox.exe", 900), VramKind::Browser);
        assert_eq!(classify("deadlock.exe", 27576), VramKind::App);
        assert_eq!(classify("Code.exe", 2244), VramKind::App);
        assert_eq!(classify("csrss.exe", 1236), VramKind::System);
        // PIDs 0 e 4 (Idle e System) são do sistema mesmo sem nome conhecido.
        assert_eq!(classify("pid 4", 4), VramKind::System);
    }

    #[test]
    fn soma_por_categoria_kernel_e_livre() {
        let names: HashMap<u32, String> = [(1, "dwm.exe"), (2, "firefox.exe"), (3, "game.exe")]
            .into_iter()
            .map(|(p, n)| (p + 100, n.to_string()))
            .collect();
        let rows = [(101, 800), (102, 600), (103, 5000), (104, 0)];
        let b = breakdown(&rows, 7000, 16_000, &names);
        let get = |k| b.segments.iter().find(|(x, _)| *x == k).map(|(_, v)| *v);
        assert_eq!(get(VramKind::App), Some(5000));
        assert_eq!(get(VramKind::Compositor), Some(800));
        assert_eq!(get(VramKind::Browser), Some(600));
        assert_eq!(get(VramKind::Kernel), Some(600)); // 7000 - 6400
        assert_eq!(get(VramKind::Free), Some(9000));
        assert_eq!(b.processes.first().map(|p| p.pid), Some(103));
        assert_eq!(b.processes.len(), 3); // o de 0 bytes fica de fora
    }

    #[test]
    fn juncoes_de_processos_na_gpu() {
        let mem = HashMap::from([
            (
                10,
                ProcMem {
                    local: 500,
                    non_local: 100,
                    committed: 700,
                    paged_override: None,
                },
            ),
            (20, ProcMem::default()), // ocioso sem VRAM nem engine
        ]);
        let eng = Engines::from([
            (10, vec![("3D".to_string(), 40.0)]),
            (30, vec![("Copy".to_string(), 5.0)]), // só engine, sem VRAM
            (40, vec![("3D".to_string(), 0.0)]),   // ocioso, fica de fora
        ]);
        let names = HashMap::from([(10, "game.exe".to_string())]);
        let list = gpu_procs(&mem, Ok(&eng), &names);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].pid, 10);
        assert_eq!(list[0].name, "game.exe");
        assert_eq!(list[0].paged(), 100);
        assert_eq!(list[1].pid, 30);
        assert_eq!(list[1].name, "pid 30");
        assert_eq!(list[1].engines, Ok(vec![("Copy".to_string(), 5.0)]));

        // Engines em falha preservam quem tem VRAM (não esconde a memória).
        let err = crate::model::neutral::<()>("waiting").unwrap_err();
        let partial = gpu_procs(&mem, Err(&err), &names);
        assert_eq!(partial.len(), 1);
        assert_eq!(partial[0].engines, Err(err));
    }

    #[test]
    fn escolhe_local_em_dgpu_e_dedicated_em_uma() {
        // dGPU (ex.: RTX 5070 Ti): Local <= Dedicated -> mantém Local.
        let local = HashMap::from([(1, 900)]);
        let ded = HashMap::from([(1, 3800)]);
        assert!(!is_uma(Some(&local), Some(&ded), 0));
        // iGPU/UMA (ex.: Radeon 680M): NonLocal == 0 e Local > Dedicated -> usa Dedicated.
        let uma_local = HashMap::from([(1, 3300)]);
        let uma_ded = HashMap::from([(1, 1300)]);
        assert!(is_uma(Some(&uma_local), Some(&uma_ded), 0));
        // Com tráfego non-local (dGPU com spill para RAM), nunca troca para Dedicated.
        assert!(!is_uma(Some(&uma_local), Some(&uma_ded), 100));
        // Without the dedicated counter (or the local one) there is nothing to switch to.
        assert!(!is_uma(Some(&uma_local), None, 0));
        assert!(!is_uma(None, Some(&uma_ded), 0));
    }

    #[test]
    fn proc_mem_separa_dedicated_e_shared_em_uma() {
        // dGPU: mantém Local / NonLocal e paged = committed - local - non_local.
        let (local, non_local, ded) = (
            HashMap::from([(10, 500)]),
            HashMap::from([(10, 100)]),
            HashMap::from([(10, 900)]),
        );
        let dgpu = build_proc_mem(
            &local,
            &non_local,
            &HashMap::from([(10, 700)]),
            Some(&ded),
            Some(&HashMap::from([(10, 120)])),
            is_uma(Some(&local), Some(&ded), sum_values(&non_local)),
        );
        assert_eq!(
            dgpu[&10],
            ProcMem {
                local: 500,
                non_local: 100,
                committed: 700,
                paged_override: None,
            }
        );

        // UMA/iGPU: non_local == 0 e local > dedicated -> separa Dedicated/Shared preservando paged.
        let (local, ded) = (HashMap::from([(10, 2200)]), HashMap::from([(10, 700)]));
        let uma = build_proc_mem(
            &local,
            &HashMap::new(),
            &HashMap::from([(10, 2600)]),
            Some(&ded),
            Some(&HashMap::from([(10, 1500)])),
            is_uma(Some(&local), Some(&ded), 0),
        );
        assert_eq!(
            uma[&10],
            ProcMem {
                local: 700,
                non_local: 1500,
                committed: 2600,
                paged_override: Some(400),
            }
        );
    }
}
