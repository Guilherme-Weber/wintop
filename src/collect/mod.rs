//! Coletores. A thread rápida usa `FastCollectors`; a lenta, `SlowCollectors`. Cada coletor
//! roda isolado por `catch_unwind`: um pânico vira falha daquela fonte, sem derrubar as outras.

#[expect(
    unsafe_code,
    reason = "AMD ADLX/ADL2 telemetry: DLL symbols called through function pointers"
)]
mod amd_gpu;
#[expect(
    unsafe_code,
    reason = "CPU topology, counters and thread pinning (NtQuerySystemInformation, SetThreadGroupAffinity)"
)]
mod cpu;
#[expect(
    unsafe_code,
    reason = "disk IOCTLs (IOCTL_DISK_PERFORMANCE, storage properties)"
)]
mod disk;
mod disk_temp;
#[expect(
    unsafe_code,
    reason = "ETW real-time session for the game frames (StartTraceW, ProcessTrace)"
)]
pub mod etw;
#[expect(unsafe_code, reason = "NVML and DXGI adapter queries")]
mod gpu;
mod gpu_engine;
pub use gpu_engine::{is_3d, is_decode, is_encode};
#[expect(
    unsafe_code,
    reason = "memory counters (GlobalMemoryStatusEx, NtQuerySystemInformation, SMBIOS)"
)]
mod memory;
#[expect(
    unsafe_code,
    reason = "on-demand module list of a process (CreateToolhelp32Snapshot)"
)]
pub mod modules;
#[expect(
    unsafe_code,
    reason = "network adapters and Wi-Fi (GetIfTable2, wlanapi)"
)]
mod net;
#[expect(
    unsafe_code,
    reason = "ETW callbacks of the per-process network counters"
)]
pub mod net_trace;
#[expect(
    unsafe_code,
    reason = "own process usage (GetProcessTimes, GetProcessMemoryInfo)"
)]
mod own;
#[expect(
    unsafe_code,
    reason = "PawnIO driver calls for CPU temperature and power"
)]
mod pawnio;
#[expect(
    unsafe_code,
    reason = "battery and AC state (GetSystemPowerStatus, CallNtPowerInformation)"
)]
mod power;
#[cfg(test)]
#[expect(
    unsafe_code,
    reason = "test-only: stop event for the fps_probe runs (CreateEventW)"
)]
mod probe_tests;
#[expect(
    unsafe_code,
    reason = "affinity and priority of a process (OpenProcess with minimal rights)"
)]
pub mod proc_ctl;
#[expect(
    unsafe_code,
    reason = "per-process TCP/UDP socket tables (GetExtendedTcpTable, GetExtendedUdpTable)"
)]
pub mod proc_net;
#[expect(
    unsafe_code,
    reason = "image path of a process by PID (NtQuerySystemInformation, QueryDosDeviceW)"
)]
pub mod proc_path;
#[expect(unsafe_code, reason = "process list from SystemProcessInformation")]
pub mod procs;
pub mod rtss;
#[expect(
    unsafe_code,
    reason = "process names for the VRAM table from a Toolhelp process snapshot"
)]
mod vram;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Instant;

use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};

use std::sync::atomic::AtomicBool;

use crate::model::{Fast, Metric, Slow, View, fail};

pub use gpu::SharedNvml;

/// NVML do processo (um só para as duas threads).
pub fn shared_nvml() -> SharedNvml {
    std::sync::Arc::new(gpu::init_nvml())
}

pub use pawnio::dll_path as pawnio_dll;
pub use rtss::RtssCollector;
pub(crate) use rtss::exe_path as rtss_exe;

/// Executa um coletor; pânico vira falha com a mensagem.
fn guarded<T>(name: &str, f: impl FnOnce() -> Metric<T>) -> Metric<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|p| {
        let msg = p
            .downcast_ref::<&str>()
            .map(ToString::to_string)
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let text = format!("{name} collector panicked: {msg}");
        crate::debug::log("panic", &text);
        fail(text)
    })
}

/// Cria um coletor; pânico na criação vira `Err` (a fonte fica marcada com falha).
fn create<T>(name: &str, f: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|_| {
        let text = format!("{name} collector panicked on startup");
        crate::debug::log("panic", &text);
        text
    })
}

#[expect(unsafe_code, reason = "GetPerformanceInfo into a local structure")]
fn perf_info() -> Result<PERFORMANCE_INFORMATION, String> {
    let mut pi = PERFORMANCE_INFORMATION {
        cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    // SAFETY: estrutura local com o tamanho informado.
    unsafe { GetPerformanceInfo(&raw mut pi, pi.cb) }
        .map(|()| pi)
        .map_err(|e| format!("GetPerformanceInfo: {e}"))
}

/// Coletores da thread rápida (intervalo principal, padrão 1 s).
pub struct FastCollectors {
    cpu: Result<cpu::CpuCollector, String>,
    pawnio: Result<pawnio::PawnIoCollector, String>,
    memory: Result<memory::MemoryCollector, String>,
    disk: Result<disk::DiskCollector, String>,
    net: Result<net::NetCollector, String>,
    gpu: Result<gpu::GpuCollector, String>,
    battery: Result<power::BatteryCollector, String>,
    own: Result<own::OwnCollector, String>,
}

fn run<C, T>(
    name: &str,
    c: &mut Result<C, String>,
    f: impl FnOnce(&mut C) -> Metric<T>,
) -> Metric<T> {
    match c {
        Ok(c) => guarded(name, || f(c)),
        Err(e) => fail(e.clone()),
    }
}

impl FastCollectors {
    pub fn new(nvml: SharedNvml) -> Self {
        Self {
            cpu: create("CPU", cpu::CpuCollector::new),
            pawnio: create("CPU sensor", pawnio::PawnIoCollector::new),
            memory: create("memory", memory::MemoryCollector::new),
            disk: create("disk", disk::DiskCollector::new),
            net: create("network", net::NetCollector::new),
            gpu: create("GPU", || gpu::GpuCollector::new(nvml)),
            battery: create("battery", power::BatteryCollector::new),
            own: create("wintop usage", own::OwnCollector::new),
        }
    }

    pub fn collect(&mut self) -> Fast {
        let start = Instant::now();
        let pi = perf_info();
        let cpu = run("CPU", &mut self.cpu, |c| Ok(c.read(pi.as_ref())));
        let cpu_sensors = run(
            "CPU sensor",
            &mut self.pawnio,
            pawnio::PawnIoCollector::read,
        );
        let memory = run("memory", &mut self.memory, |c| Ok(c.read(pi.as_ref())));
        let disks = run("disk", &mut self.disk, disk::DiskCollector::read);
        let nics = run("network", &mut self.net, net::NetCollector::read);
        let gpus = run("GPU", &mut self.gpu, gpu::GpuCollector::read);
        let battery = run("battery", &mut self.battery, power::BatteryCollector::read);
        let own = run("wintop usage", &mut self.own, own::OwnCollector::read);
        Fast {
            cpu,
            cpu_sensors,
            memory,
            disks,
            nics,
            gpus,
            battery,
            own,
            took: start.elapsed(),
        }
    }
}

/// Coletores da thread lenta (leituras caras e as das abas Processos e GPU).
pub struct SlowCollectors {
    gpu: Result<gpu::GpuSlowCollector, String>,
    disk_temp: Result<disk_temp::DiskTempCollector, String>,
    procs: procs::ProcCollector,
}

/// Espera entre a 1ª leitura das taxas (aba recém-aberta) e a publicada.
const TAB_WARMUP: std::time::Duration = std::time::Duration::from_millis(300);

impl SlowCollectors {
    pub fn new(nvml: SharedNvml) -> Self {
        Self {
            gpu: create("GPU PCIe", || gpu::GpuSlowCollector::new(nvml)),
            disk_temp: create("disk temperature", disk_temp::DiskTempCollector::new),
            procs: procs::ProcCollector::new(),
        }
    }

    /// `stop`: parada pedida (a leitura dos discos, lenta, desiste entre um disco e outro; durante
    /// o aquecimento de aba devolve `None` para não publicar falhas falsas de encerramento).
    /// `wait`: espera interrompível pela `Condvar` do motor (`true` = parar).
    /// `view`: abas visíveis; processos e engines da GPU só são coletados com elas à vista
    /// (ao abrir, uma leitura de aquecimento e ~300 ms de espera: as taxas precisam de duas).
    /// `game_pid`: PID do jogo em foco (0 = nenhum), para medir o working set privado dele na
    /// barra da RAM sem abrir o processo.
    pub fn collect(
        &mut self,
        stop: &AtomicBool,
        wait: impl Fn(std::time::Duration) -> bool,
        view: View,
        game_pid: u32,
    ) -> Option<Slow> {
        let start = Instant::now();
        let want_procs = view.procs || view.gpu;
        if !want_procs {
            self.procs.reset(game_pid != 0);
        }
        // Aquecimento das taxas que acabaram de entrar em vista.
        let mut warm = false;
        if want_procs && !self.procs.primed(view) {
            let _ = guarded("process", || self.procs.prime(view));
            warm = true;
        }
        if let Ok(g) = &mut self.gpu {
            warm |= catch_unwind(AssertUnwindSafe(|| g.prepare_engines(view.gpu))).unwrap_or(false);
        }
        if warm && wait(TAB_WARMUP) {
            return None;
        }
        // Aba trocada entre Processos e GPU logo depois de uma leitura: a taxa precisa de uma
        // janela mínima (senão o tempo do sistema nem avançou um tick e a CPU sai 0%).
        if want_procs
            && let Some(left) = TAB_WARMUP.checked_sub(self.procs.since_last())
            && wait(left)
        {
            return None;
        }
        let procs = want_procs.then(|| guarded("process", || self.procs.read(view)));
        // Known only when the list was read: a read that failed never got to these sources.
        let listed = matches!(procs, Some(Ok(_)));
        let proc_conns =
            (listed && view.conns).then(|| self.procs.conns_error().map_or(Ok(()), Err));
        let proc_net = (listed && view.net).then(|| self.procs.net_error().map_or(Ok(()), Err));
        let game_ram = if game_pid == 0 {
            None
        } else if let Some(Ok(list)) = &procs {
            list.iter()
                .find(|p| p.pid == game_pid)
                .map(|p| (game_pid, p.mem))
        } else {
            self.procs
                .private_ws_cached(game_pid)
                .map(|mem| (game_pid, mem))
        };
        // Nomes dos processos: da lista recém-lida (aba aberta); senão o cache do coletor.
        // Borrowed: no copy of every process name.
        let names: Option<std::collections::HashMap<u32, &str>> = match &procs {
            Some(Ok(list)) => Some(list.iter().map(|p| (p.pid, p.name.as_str())).collect()),
            _ => None,
        };
        let gpus = run("GPU PCIe", &mut self.gpu, |g| {
            g.read(view.gpu, names.as_ref())
        });
        let disk_temps = run("disk temperature", &mut self.disk_temp, |c| c.read(stop));
        Some(Slow {
            gpus,
            disk_temps,
            procs: procs.map(std::sync::Arc::new),
            game_ram,
            proc_conns,
            proc_net,
            took: start.elapsed(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panico_vira_falha() {
        let r: Metric<u32> = guarded("test", || panic!("boom"));
        assert_eq!(r, fail("test collector panicked: boom"));
        assert_eq!(guarded("test", || Ok(3)), Ok(3));
    }
}
