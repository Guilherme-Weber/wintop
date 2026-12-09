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

/// Monta o detalhamento a partir das leituras (separado para teste).
pub(super) fn breakdown(
    per_process: &[(u32, u64)],
    adapter_used: u64,
    total: u64,
    names: &HashMap<u32, String>,
) -> VramBreakdown {
    let mut processes: Vec<VramProc> = per_process
        .iter()
        .filter(|(_, b)| *b > 0)
        .map(|&(pid, local)| {
            let name = names
                .get(&pid)
                .cloned()
                .unwrap_or_else(|| format!("pid {pid}"));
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

/// VRAM de um processo em bytes: local, não local (spill para a RAM) e confirmada.
type ProcMem = (u64, u64, u64);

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
    names: &HashMap<u32, String>,
) -> Vec<GpuProc> {
    let mut pids: Vec<u32> = mem.keys().copied().collect();
    if let Ok(e) = engines {
        pids.extend(e.keys().copied());
    }
    pids.sort_unstable();
    pids.dedup();
    pids.into_iter()
        .map(|pid| {
            let (local, non_local, committed) = mem.get(&pid).copied().unwrap_or_default();
            GpuProc {
                pid,
                name: names
                    .get(&pid)
                    .cloned()
                    .unwrap_or_else(|| format!("pid {pid}")),
                local,
                non_local,
                committed,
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
        let local = query.add(r"\GPU Process Memory(*)\Local Usage");
        let shared = query.add(r"\GPU Process Memory(*)\Shared Usage");
        let non_local = query.add(r"\GPU Process Memory(*)\Non Local Usage");
        let committed = query.add(r"\GPU Process Memory(*)\Total Committed");
        let adapter = query.add(r"\GPU Adapter Memory(*)\Dedicated Usage");
        let adapter_shared = query.add(r"\GPU Adapter Memory(*)\Shared Usage");
        Self {
            query,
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

    /// VRAM local, não local e confirmada por PID (aba GPU), da coleta feita pelo `begin_cycle`.
    /// Quando `local` já foi lido no `breakdown`, reaproveita sem reler o contador PDH.
    fn per_process_detail(
        &self,
        luid: &str,
        local: Option<&[VramProc]>,
    ) -> Result<HashMap<u32, ProcMem>, String> {
        let mut out: HashMap<u32, ProcMem> = HashMap::new();
        if let Some(procs) = local {
            for p in procs {
                out.entry(p.pid).or_default().0 = p.local;
            }
        } else {
            for (pid, v) in self.per_process(&self.local, luid)? {
                out.entry(pid).or_default().0 = v;
            }
        }
        for (pid, v) in self.per_process(&self.non_local, luid)? {
            out.entry(pid).or_default().1 = v;
        }
        for (pid, v) in self.per_process(&self.committed, luid)? {
            out.entry(pid).or_default().2 = v;
        }
        Ok(out)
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
        external_names: Option<&HashMap<u32, String>>,
    ) -> AdapterMemory {
        let (dedicated, lost_ded) = match (adapter, total, collected) {
            (Ok((l, _)), Ok(t), Ok(())) => self.read_kind(false, l, t, external_names),
            (Err(e), _, _) => (Err(e.clone()), false),
            (_, Err(e), _) => (Err(e), false),
            (_, _, Err(e)) => (fail(e.clone()), false),
        };
        let (shared, lost_shr) = match (adapter, collected) {
            (Ok((l, shared_total)), Ok(())) => {
                self.read_kind(true, l, *shared_total, external_names)
            }
            (Err(e), _) => (Err(e.clone()), false),
            (_, Err(e)) => (fail(e.clone()), false),
        };
        let procs = engines.map(|eng| {
            let (l, _) = adapter.clone()?;
            // LUID trocado (reset): a lista vazia esconderia a causa.
            if lost_ded {
                return fail(super::gpu::NO_PDH_INSTANCE);
            }
            collected.clone().or_else(fail)?;
            let local = dedicated.as_ref().ok().map(|b| b.processes.as_slice());
            let mem = self.per_process_detail(&l, local).or_else(fail)?;
            if external_names.is_none() {
                // Sem a lista de processos: o cache cobre os PIDs desta lista.
                let engine_pids: Vec<u32> = eng.map_or_default(|e| e.keys().copied().collect());
                self.refresh_names(mem.keys().copied().chain(engine_pids));
            }
            let list = gpu_procs(&mem, eng, external_names.unwrap_or(&self.names));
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
        names: Option<&HashMap<u32, String>>,
    ) -> (Metric<VramBreakdown>, bool) {
        let proc_slot = if is_shared { &self.shared } else { &self.local };
        let per_process = match self.per_process(proc_slot, luid) {
            Ok(p) => p,
            Err(e) => return (fail(e), false),
        };
        if names.is_none() {
            // Só os PIDs que de fato usam memória (os de 0 bytes nem aparecem na barra).
            let using: Vec<u32> = per_process
                .iter()
                .filter(|(_, v)| **v > 0)
                .map(|(p, _)| *p)
                .collect();
            self.refresh_names(using.into_iter());
        }
        let names = names.unwrap_or(&self.names);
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
        let list: Vec<(u32, u64)> = per_process.into_iter().collect();
        (Ok(breakdown(&list, adapter_used, total, names)), false)
    }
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
            (10, (500, 100, 700)),
            (20, (0, 0, 0)), // ocioso sem VRAM nem engine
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
}
