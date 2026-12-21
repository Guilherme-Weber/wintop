//! FPS pelo RTSS e ETW (thread própria): Shared Memory RTSSSharedMemoryV2 (shm.rs), pipe de
//! frametime (pipe.rs) e agregação de frames/lows/frame gen (ETW + pipe + Shared Memory).

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::WaitForSingleObject;

#[expect(
    unsafe_code,
    reason = "overlapped named pipe server for the RTSS frametime stream"
)]
mod pipe;
#[expect(
    unsafe_code,
    reason = "RTSS Shared Memory layout read through raw offsets"
)]
mod shm;

use pipe::PipeServer;
pub(crate) use shm::exe_path;
pub use shm::hooked_now;
use shm::{
    ACTIVE_MS, App, MAX_APPS, SHM_NAME, api_name, is_ignored, read_apps, select_game_by, start_rtss,
};

/// Frames guardados por app: 1000 FPS × 60 s.
const MAX_FRAMES: usize = 60_000;
/// Índices ainda fora da Shared Memory: quantos e quantos frames cada (4 s a 1000 FPS).
const MAX_UNKNOWN_RINGS: usize = 8;
/// Apps com a janela completa de frames (os 3D mais recentes da Shared Memory).
const MAX_KNOWN: usize = 8;
const UNKNOWN_FRAMES: usize = 4096;

use crate::collect::etw;
use crate::model::{Fps, FrameGen, FrameSource, Game, Metric, Missing, Reason, fail, neutral};
use crate::shm::SharedView;

/// Janela em que um jogo exato (pipe) continua exato sem frames: acima de `ACTIVE_MS` (que usa
/// o relógio do RTSS, de 15,6 ms), para um travamento de ~2 s não piscar como "approx.".
const EXACT_GRACE: Duration = Duration::from_millis(ACTIVE_MS as u64 + 500);
/// Pausa sem frames a partir da qual o FPS passa a contar o tempo parado.
const FREEZE_MIN_US: u64 = 50_000;
/// Período mais longo entre amostras da thread do RTSS (sem jogo).
const RTSS_PERIOD_MAX: Duration = Duration::from_secs(1);
/// Janela dos lows.
const WINDOW: Duration = Duration::from_secs(60);
/// Recalcular os lows no máximo uma vez por segundo (ordenar ~9 mil frames).
const LOWS_EVERY: Duration = Duration::from_secs(1);
/// GPU ocupada nesta fração do frame (ou mais) = limitado pela GPU.
const GPU_BOUND: f64 = 0.9;
/// Depois de iniciar o RTSS, quanto esperar a Shared Memory antes de chamar de falha.
const RTSS_START_GRACE: Duration = Duration::from_secs(15);
/// Sem Shared Memory depois de iniciar: nova tentativa a cada minuto.
const RTSS_START_RETRY: Duration = Duration::from_secs(60);
/// Atraso da entrega do ETW (flush de 100 ms + consumidor): as contas dos frames por ETW usam
/// "agora" menos isto, para o último segundo não parecer vazio nem um congelamento.
const ETW_LAG: Duration = Duration::from_millis(250);
/// Swap chains acompanhadas por jogo (a principal é a com mais frames no último segundo).
const MAX_CHAINS: usize = 4;
/// Sem jogo escolhido, o ETW continua no último por até isto (o histórico dele não se perde
/// num congelamento ou numa troca rápida de foco).
const ETW_HOLD: Duration = Duration::from_secs(10);
/// Intervalo maior que isto entre dois Present não vira frametime (jogo minimizado).
const MAX_FRAME_US: u64 = 60_000_000;
/// Marcadores de frame real guardados (2 s a 2000 FPS reais).
const MAX_REAL: usize = 4096;
/// Multiplicador visto há no máximo isto vale como frame gen ativo.
const MULT_FRESH: Duration = Duration::from_secs(2);
/// Sem multiplicador informado: apresentados/reais a partir disto = frame gen.
const FG_RATIO: f64 = 1.6;

/// (1% low, 0,1% low) em FPS: média dos frametimes do 1% (0,1%) mais lento. Exige 100
/// amostras; com menos de 1000, o 0,1% usa o pior frame. Usa `select_nth_unstable_by` (O(n))
/// reaproveitando `buf` para evitar alocar até 240 KB por segundo.
/// The buffer is reserved from the iterator's upper bound (the filter would hide it and the
/// first windows would grow geometrically) and shrinks when far above what it holds.
fn lows_into(buf: &mut Vec<u32>, samples_us: impl Iterator<Item = u32>) -> Option<(f64, f64)> {
    buf.clear();
    buf.reserve(samples_us.size_hint().1.unwrap_or(0));
    buf.extend(samples_us.filter(|&u| u > 0));
    let lows = lows_of(buf);
    shrink_scratch(buf);
    lows
}

/// Smallest capacity the lows buffer keeps (a few seconds of frames).
const LOWS_SCRATCH_MIN: usize = 2048;

/// Gives back a lows buffer more than 4× larger than its contents (the game closed or its
/// frame rate dropped).
fn shrink_scratch(buf: &mut Vec<u32>) {
    let keep = buf.len().max(LOWS_SCRATCH_MIN);
    if buf.capacity() > 4 * keep {
        buf.shrink_to(keep);
    }
}

fn lows_of(buf: &mut [u32]) -> Option<(f64, f64)> {
    let n = buf.len();
    if n < 100 {
        return None;
    }
    let k1 = (n / 100).clamp(1, n);
    let k01 = (n / 1000).clamp(1, n);
    // Particiona os `k1` maiores (frametimes mais lentos) no prefixo `..k1`, depois os `k01`
    // maiores dentro de `..k1`: O(n) em vez de O(n log n).
    buf.select_nth_unstable_by(k1 - 1, |a, b| b.cmp(a));
    let avg_fps = |slice: &[u32]| {
        let avg = slice.iter().map(|&u| u64::from(u)).sum::<u64>() as f64 / slice.len() as f64;
        (avg > 0.0).then(|| 1e6 / avg)
    };
    let low1 = avg_fps(&buf[..k1])?;
    if k01 < k1 {
        buf[..k1].select_nth_unstable_by(k01 - 1, |a, b| b.cmp(a));
    }
    let low01 = avg_fps(&buf[..k01])?;
    Some((low1, low01))
}

#[cfg(test)]
fn lows(samples_us: impl Iterator<Item = u32>) -> Option<(f64, f64)> {
    lows_into(&mut Vec::new(), samples_us)
}

/// Frames de um app (pipe, por índice da Shared Memory, ou amostras aproximadas, por PID).
#[derive(Default)]
struct Ring {
    /// PID dono do índice (o índice volta a ser usado quando o app fecha).
    pid: Option<u32>,
    frames: VecDeque<(Instant, u32)>,
}

impl Ring {
    fn push(&mut self, at: Instant, us: u32) {
        self.push_capped(at, us, MAX_FRAMES);
    }

    /// O pipe aceita escrita de processos sem elevação: um cliente inundando não cresce a
    /// memória sem limite (descarta os mais antigos).
    fn push_capped(&mut self, at: Instant, us: u32, cap: usize) {
        while self.frames.len() >= cap.max(1) {
            self.frames.pop_front();
        }
        self.frames.push_back((at, us));
    }

    fn prune(&mut self, now: Instant) {
        while self
            .frames
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > WINDOW)
        {
            self.frames.pop_front();
        }
        // Depois de um pico (menu sem limite de FPS), devolve a memória.
        if self.frames.capacity() > 4 * self.frames.len().max(1024) {
            self.frames.shrink_to(self.frames.len() * 2);
        }
    }

    /// Há frames nos últimos `within`.
    fn recent(&self, now: Instant, within: Duration) -> bool {
        self.frames
            .back()
            .is_some_and(|(t, _)| now.duration_since(*t) <= within)
    }

    /// Frametimes do segundo que termina em `now` (frames depois de `now` ficam de fora: pelo
    /// ETW, `now` é "agora" menos o atraso da entrega).
    fn last_second(&self, now: Instant) -> impl Iterator<Item = u32> + '_ {
        self.frames
            .iter()
            .rev()
            .skip_while(move |(t, _)| *t > now)
            .take_while(move |(t, _)| now.duration_since(*t) <= Duration::from_secs(1))
            .map(|(_, us)| *us)
    }
}

/// Frames de uma swap chain do jogo pelo ETW.
#[derive(Default)]
struct Chain {
    last_qpc: Option<i64>,
    /// QPC of the previous successful `DXGI Present_Stop` on this swap chain.
    last_stop_qpc: Option<i64>,
    /// CPU busy time (µs) between `Present_Stop[n-1]` and `Present_Start[n]`, awaiting `Present_Stop[n]`.
    pending_busy_us: Option<u32>,
    /// Per-frame `(at, cpu_busy_us, cpu_wait_us)` pairs (pruned to 2 s).
    cpu_times: VecDeque<(Instant, u32, u32)>,
    ring: Ring,
    /// Pior frametime desde a última publicação.
    peak: Option<u32>,
}

/// Maximum number of concurrent in-flight presents / pending Reflex frames tracked per game.
const MAX_IN_FLIGHT: usize = 64;

/// Frames do jogo pelo ETW (só do PID com os providers ligados).
#[derive(Default)]
struct EtwFrames {
    pid: Option<u32>,
    /// Desde quando os providers estão ligados para `pid`: antes de 1 s completo de eventos, a
    /// contagem de frames reais ainda não vale.
    since: Option<Instant>,
    chains: HashMap<u64, Chain>,
    /// Active DXGI `Present_Start` awaiting `Present_Stop` on the same thread: `tid -> (swapchain, start_qpc)`.
    in_flight: HashMap<u32, (u64, i64)>,
    /// Recent Reflex `SIMULATION_START` timestamps by `FrameID`, paired with `PRESENT_END`.
    sim_starts: VecDeque<(u64, i64)>,
    /// Recent Reflex approximate render latencies `(at, lat_us)` (pruned to 2 s).
    render_lat: VecDeque<(Instant, u32)>,
    /// Reflex `PRESENT_START` of the real frame in flight: `(frame_id, qpc, cpu_busy_us)`.
    app_present: Option<(u64, i64, Option<u32>)>,
    /// QPC of the last Reflex `PRESENT_END` that closed a `PRESENT_START`.
    app_last_end_qpc: Option<i64>,
    /// Per real frame `(at, cpu_busy_us, cpu_wait_us)` from the Reflex present markers (pruned
    /// to 2 s): with frame generation the DXGI presents also include the generated frames.
    app_cpu: VecDeque<(Instant, u32, u32)>,
    /// Início de cada frame real (Reflex `SIMULATION_START`).
    real: VecDeque<Instant>,
    /// Início de cada frame real pelo `Intel-PresentMon` (`AppSimulationStart_Info`).
    pm_real: VecDeque<Instant>,
    /// Frames classificados como originais pelo `Intel-PresentMon` (`PresentFrameType`/`FlipFrameType`).
    pm_orig: VecDeque<Instant>,
    /// Frames classificados como gerados pelo `Intel-PresentMon` (XeSS-FG, FSR-FG, AFMF, DLSS).
    pm_gen: VecDeque<Instant>,
    /// Último multiplicador informado (1 = frame gen desligado).
    mult: Option<(Instant, u32)>,
    scratch: Vec<etw::Event>,
}

/// Average `(cpu_busy_ms, cpu_wait_ms)` of the `(at, busy_us, wait_us)` samples in `(t-1s)..=t`.
fn average_cpu(samples: &VecDeque<(Instant, u32, u32)>, t: Instant) -> Option<(f64, f64)> {
    let start = t.checked_sub(Duration::from_secs(1))?;
    let mut busy_sum = 0u64;
    let mut wait_sum = 0u64;
    let mut count = 0u64;
    for &(at, b, w) in samples {
        if at > start && at <= t {
            busy_sum += u64::from(b);
            wait_sum += u64::from(w);
            count += 1;
        }
    }
    (count > 0).then(|| {
        (
            busy_sum as f64 / count as f64 / 1000.0,
            wait_sum as f64 / count as f64 / 1000.0,
        )
    })
}

fn push_ts(q: &mut VecDeque<Instant>, at: Instant) {
    if q.len() >= MAX_REAL {
        q.pop_front();
    }
    let at = q.back().copied().map_or(at, |l| at.max(l));
    q.push_back(at);
}

fn prune_ts(q: &mut VecDeque<Instant>, now: Instant) {
    while q
        .front()
        .is_some_and(|t| now.saturating_duration_since(*t) > Duration::from_secs(2))
    {
        q.pop_front();
    }
}

impl EtwFrames {
    fn retarget(&mut self, pid: Option<u32>, now: Instant) {
        if self.pid != pid {
            self.pid = pid;
            self.since = pid.map(|_| now);
            self.chains.clear();
            self.in_flight.clear();
            self.sim_starts.clear();
            self.render_lat.clear();
            self.app_present = None;
            self.app_last_end_qpc = None;
            self.app_cpu.clear();
            self.real.clear();
            self.pm_real.clear();
            self.pm_orig.clear();
            self.pm_gen.clear();
            self.mult = None;
            // No target any more (reached only after `ETW_HOLD` without a game, so Alt-Tab does
            // not thrash): give the per-game buffers back.
            if pid.is_none() {
                self.chains.shrink_to_fit();
                self.in_flight.shrink_to_fit();
                self.sim_starts.shrink_to_fit();
                self.render_lat.shrink_to_fit();
                self.app_cpu.shrink_to_fit();
                self.real.shrink_to_fit();
                self.pm_real.shrink_to_fit();
                self.pm_orig.shrink_to_fit();
                self.pm_gen.shrink_to_fit();
                self.scratch = Vec::new();
            }
        }
    }

    /// Eventos novos da sessão. `now_qpc` e `freq`: o QPC lido junto com `now`.
    fn ingest(&mut self, events: &mut Vec<etw::Event>, now_qpc: i64, freq: i64, now: Instant) {
        let age_us = |q: i64| etw::ticks_us(now_qpc.saturating_sub(q), freq);
        let Some(pid) = self.pid else {
            events.clear();
            return;
        };
        for ev in events.drain(..) {
            if ev.pid != pid {
                continue;
            }
            let at = now
                .checked_sub(Duration::from_micros(age_us(ev.qpc)))
                .unwrap_or(now);
            // Fila em ordem de tempo (prune, recent e last_second dependem disso).
            let after = |last: Option<Instant>| last.map_or(at, |l| at.max(l));
            match ev.kind {
                etw::Kind::Present { swapchain } => {
                    if !self.chains.contains_key(&swapchain) && self.chains.len() >= MAX_CHAINS {
                        let oldest = self
                            .chains
                            .iter()
                            .min_by_key(|(_, c)| c.ring.frames.back().map(|f| f.0))
                            .map(|(k, _)| *k);
                        if let Some(k) = oldest {
                            self.chains.remove(&k);
                        }
                    }
                    let c = self.chains.entry(swapchain).or_default();
                    if self.in_flight.len() < MAX_IN_FLIGHT || self.in_flight.contains_key(&ev.tid)
                    {
                        self.in_flight.insert(ev.tid, (swapchain, ev.qpc));
                    }
                    if let Some(stop) = c.last_stop_qpc
                        && ev.qpc >= stop
                    {
                        let busy = etw::ticks_us(ev.qpc.saturating_sub(stop), freq);
                        if busy <= MAX_FRAME_US {
                            c.pending_busy_us = Some(busy as u32);
                        }
                    }
                    match c.last_qpc {
                        // Fora de ordem (buffers de CPUs diferentes): ignorado.
                        Some(last) if ev.qpc <= last => {}
                        Some(last) => {
                            let us = etw::ticks_us(ev.qpc.saturating_sub(last), freq);
                            if us > 0 && us <= MAX_FRAME_US {
                                let us = us as u32;
                                let at = after(c.ring.frames.back().map(|f| f.0));
                                c.ring.push(at, us);
                                c.peak = Some(c.peak.map_or(us, |p| p.max(us)));
                            }
                            c.last_qpc = Some(ev.qpc);
                        }
                        None => c.last_qpc = Some(ev.qpc),
                    }
                }
                etw::Kind::PresentStop { ok } => {
                    if let Some((swapchain, start_qpc)) = self.in_flight.remove(&ev.tid)
                        && ok
                        && ev.qpc >= start_qpc
                        && let Some(c) = self.chains.get_mut(&swapchain)
                    {
                        let wait = etw::ticks_us(ev.qpc.saturating_sub(start_qpc), freq);
                        c.last_stop_qpc = Some(ev.qpc);
                        if wait <= MAX_FRAME_US
                            && let Some(busy) = c.pending_busy_us.take()
                        {
                            if c.cpu_times.len() >= MAX_REAL {
                                c.cpu_times.pop_front();
                            }
                            let ts = after(c.cpu_times.back().map(|x| x.0));
                            c.cpu_times.push_back((ts, busy, wait as u32));
                        }
                    }
                }
                etw::Kind::SimStart { frame_id } => {
                    push_ts(&mut self.real, at);
                    if let Some(fid) = frame_id {
                        if self.sim_starts.len() >= MAX_IN_FLIGHT {
                            self.sim_starts.pop_front();
                        }
                        self.sim_starts.push_back((fid, ev.qpc));
                    }
                }
                etw::Kind::AppPresentStart { frame_id } => {
                    let busy = self
                        .app_last_end_qpc
                        .filter(|end| ev.qpc >= *end)
                        .map(|end| etw::ticks_us(ev.qpc.saturating_sub(end), freq))
                        .filter(|b| *b <= MAX_FRAME_US)
                        .map(|b| b as u32);
                    self.app_present = Some((frame_id, ev.qpc, busy));
                }
                etw::Kind::PresentEnd { frame_id } => {
                    if let Some((fid, start_qpc, busy)) = self.app_present
                        && fid == frame_id
                        && ev.qpc >= start_qpc
                    {
                        self.app_present = None;
                        self.app_last_end_qpc = Some(ev.qpc);
                        let wait = etw::ticks_us(ev.qpc.saturating_sub(start_qpc), freq);
                        if let Some(busy) = busy
                            && wait <= MAX_FRAME_US
                        {
                            if self.app_cpu.len() >= MAX_REAL {
                                self.app_cpu.pop_front();
                            }
                            let ts = after(self.app_cpu.back().map(|x| x.0));
                            self.app_cpu.push_back((ts, busy, wait as u32));
                        }
                    }
                    if let Some(pos) = self.sim_starts.iter().position(|&(id, _)| id == frame_id) {
                        let (_, start_qpc) = self.sim_starts[pos];
                        self.sim_starts.remove(pos);
                        if ev.qpc > start_qpc {
                            let lat = etw::ticks_us(ev.qpc.saturating_sub(start_qpc), freq);
                            if lat > 0 && lat <= MAX_FRAME_US {
                                if self.render_lat.len() >= MAX_REAL {
                                    self.render_lat.pop_front();
                                }
                                let ts = after(self.render_lat.back().map(|x| x.0));
                                self.render_lat.push_back((ts, lat as u32));
                            }
                        }
                    }
                }
                etw::Kind::Multiplier(v) => self.mult = Some((at, v)),
                etw::Kind::PmSimStart => push_ts(&mut self.pm_real, at),
                etw::Kind::PmFrame { generated: false } => push_ts(&mut self.pm_orig, at),
                etw::Kind::PmFrame { generated: true } => push_ts(&mut self.pm_gen, at),
            }
        }
        prune_ts(&mut self.real, now);
        prune_ts(&mut self.pm_real, now);
        prune_ts(&mut self.pm_orig, now);
        prune_ts(&mut self.pm_gen, now);
        while self
            .render_lat
            .front()
            .is_some_and(|(t, _)| now.saturating_duration_since(*t) > Duration::from_secs(2))
        {
            self.render_lat.pop_front();
        }
        while self
            .app_cpu
            .front()
            .is_some_and(|(t, _, _)| now.saturating_duration_since(*t) > Duration::from_secs(2))
        {
            self.app_cpu.pop_front();
        }
        for c in self.chains.values_mut() {
            c.ring.prune(now);
            while c
                .cpu_times
                .front()
                .is_some_and(|(t, _, _)| now.saturating_duration_since(*t) > Duration::from_secs(2))
            {
                c.cpu_times.pop_front();
            }
        }
    }

    /// Average `(cpu_busy_ms, cpu_wait_ms)` over the 1 s window ending at `t` for `chain_id`.
    fn cpu_time(&self, chain_id: u64, t: Instant) -> Option<(f64, f64)> {
        average_cpu(&self.chains.get(&chain_id)?.cpu_times, t)
    }

    /// Average `(cpu_busy_ms, cpu_wait_ms)` per real frame over `(t-1s)..=t`, from the Reflex
    /// present markers: the figure to show with frame generation, where the DXGI presents of the
    /// swap chain also carry the generated frames (PresentMon counts application frames only).
    fn app_cpu_time(&self, t: Instant) -> Option<(f64, f64)> {
        average_cpu(&self.app_cpu, t)
    }

    /// Average Reflex PCL render latency (`SIMULATION_START -> PRESENT_END`) in ms over `(t-1s)..=t`.
    fn render_latency(&self, t: Instant) -> Option<f64> {
        let start = t.checked_sub(Duration::from_secs(1))?;
        let mut sum = 0u64;
        let mut count = 0u64;
        for &(at, lat) in &self.render_lat {
            if at > start && at <= t {
                sum += u64::from(lat);
                count += 1;
            }
        }
        (count > 0).then(|| sum as f64 / count as f64 / 1000.0)
    }

    /// Swap chain principal: com frames recentes (até `t`), a de mais frames no último segundo.
    /// Só conta a que já tem frame em `t` ou antes (os primeiros frames do ETW chegam depois do
    /// corte: até lá vale a fonte anterior, sem uma amostra "sem frames").
    fn dominant(&self, t: Instant) -> Option<u64> {
        self.chains
            .iter()
            .filter(|(_, c)| c.ring.frames.front().is_some_and(|f| f.0 <= t))
            .filter(|(_, c)| c.ring.recent(t, EXACT_GRACE))
            .max_by_key(|(_, c)| {
                (
                    c.ring.last_second(t).count(),
                    c.ring.frames.back().map(|f| f.0),
                )
            })
            .map(|(k, _)| *k)
    }

    /// Frame gen no segundo que termina em `t`: `presented` = frames apresentados nessa mesma
    /// janela. Prioridade:
    /// 1. Classificação explícita por frame do `Intel-PresentMon` (`PresentFrameType`/`FlipFrameType`:
    ///    XeSS-FG, AMD FSR-FG, AMD AFMF, DLSS): se há frames originais e gerados, FG está ativo.
    /// 2. `PCL` (NVIDIA Reflex `SIMULATION_START` + multiplicador Streamline) ou, sem PCL,
    ///    `Intel-PresentMon::AppSimulationStart` (ex.: FSR Frame Interpolation sem Reflex); nunca
    ///    somados, para não duplicar quando ambos disparam juntos.
    ///
    /// Só com a janela inteira coberta desde a troca de jogo (no aquecimento a contagem sairia baixa).
    fn framegen(&self, t: Instant, now: Instant, presented: f64) -> Option<FrameGen> {
        let start = t.checked_sub(Duration::from_secs(1))?;
        if self.since.is_none_or(|s| s > start) {
            return None;
        }
        let count_in = |q: &VecDeque<Instant>| q.iter().filter(|a| **a > start && **a <= t).count();
        let pm_orig = count_in(&self.pm_orig);
        let pm_gen = count_in(&self.pm_gen);
        if pm_gen > 0 && pm_orig > 0 {
            let ref_presented = if presented > 0.0 {
                presented
            } else {
                (pm_orig + pm_gen) as f64
            };
            let effective =
                (pm_orig >= 5).then(|| (ref_presented / pm_orig as f64).clamp(1.0, 16.0));
            return Some(FrameGen {
                real_fps: pm_orig as f64,
                multiplier: None,
                effective,
            });
        }
        let pcl_real = count_in(&self.real);
        let real = if pcl_real > 0 {
            pcl_real
        } else {
            count_in(&self.pm_real)
        };
        let mult = self
            .mult
            .filter(|(a, _)| now.saturating_duration_since(*a) <= MULT_FRESH)
            .map(|m| m.1);
        let active = match mult {
            Some(m) => m >= 2,
            None => real >= 5 && presented / real as f64 >= FG_RATIO,
        };
        let effective =
            (real >= 5 && presented > 0.0).then(|| (presented / real as f64).clamp(1.0, 16.0));
        (real > 0 && active).then_some(FrameGen {
            real_fps: real as f64,
            multiplier: mult,
            effective,
        })
    }
}

// --- Coletor ---

/// `Fps` com a mesma falha em tudo (pânico ou início impossível da thread).
pub fn failed(cause: impl Into<Reason>) -> Fps {
    let m = Missing::Fail(cause.into());
    Fps {
        rtss: Err(m.clone()),
        pipe: Err(m.clone()),
        etw: Err(m.clone()),
        game: Err(m),
        hooked: Vec::new(),
    }
}

/// Set of Shared Memory app indexes (`0..MAX_APPS`) on the stack; other values are never in it.
#[derive(Clone, Copy, Default)]
struct Slots([u64; MAX_APPS / 64]);

impl Slots {
    fn contains(&self, i: u32) -> bool {
        let i = i as usize;
        i < MAX_APPS && self.0[i / 64] & (1 << (i % 64)) != 0
    }

    fn insert(&mut self, i: u32) {
        let i = i as usize;
        if i < MAX_APPS {
            self.0[i / 64] |= 1 << (i % 64);
        }
    }

    fn clear(&mut self) {
        self.0 = [0; MAX_APPS / 64];
    }
}

impl FromIterator<u32> for Slots {
    fn from_iter<I: IntoIterator<Item = u32>>(iter: I) -> Self {
        let mut s = Self::default();
        for i in iter {
            s.insert(i);
        }
        s
    }
}

/// Lows em cache: (instante, PID, fonte, valor).
type LowsCache = Option<(Instant, u32, FrameSource, Metric<(f64, f64)>)>;

/// Estado puro e testável da agregação de frames (ETW > pipe > Shared Memory), detecção de
/// congelamento, lows e frame gen, sem dependência de handles do Windows nem de `Instant::now()`.
struct FrameTracker {
    /// Frames do pipe por índice da Shared Memory.
    exact: HashMap<u32, Ring>,
    /// Índices dos apps (fora dos ignorados) na última amostra: os que o pipe guarda inteiros.
    known: Slots,
    /// Índices de apps ignorados (navegadores, overlays): os frames deles são descartados.
    ignored: Slots,
    /// Executáveis (minúsculos) que nunca viram o jogo (`config.toml`, `[rtss] ignored`).
    ignored_names: Vec<String>,
    /// PID of our own portable `WindowsTerminal.exe` host (never treated as a 3D game even if
    /// `[rtss] ignored` is empty).
    host_pid: Option<u32>,
    /// Amostras aproximadas da Shared Memory por PID.
    approx: HashMap<u32, Ring>,
    frames: EtwFrames,
    /// Último jogo escolhido e quando: o ETW continua nele por `ETW_HOLD` sem jogo escolhido
    /// (um congelamento tira o jogo da lista de ativos do RTSS por um instante).
    last_game: Option<(u32, Instant)>,
    lows: LowsCache,
    /// Buffer reaproveitado para o cálculo dos lows (evita realocar até 240 KB por segundo).
    lows_scratch: Vec<u32>,
    /// PID e momento da publicação anterior do jogo (para o pior frame desde então).
    published: Option<(u32, Instant)>,
}

impl FrameTracker {
    fn new(ignored_names: Vec<String>) -> Self {
        Self {
            exact: HashMap::new(),
            known: Slots::default(),
            ignored: Slots::default(),
            ignored_names,
            host_pid: None,
            approx: HashMap::new(),
            frames: EtwFrames::default(),
            last_game: None,
            lows: None,
            lows_scratch: Vec::new(),
            published: None,
        }
    }

    fn reset(&mut self, now: Instant) {
        self.exact.clear();
        self.approx.clear();
        self.lows = None;
        self.lows_scratch = Vec::new();
        self.last_game = None;
        self.frames.retarget(None, now);
        // Sem Shared Memory válida, nenhum índice é "conhecido" (o teto vale para todos).
        self.known.clear();
        self.ignored.clear();
        self.published = None;
    }

    /// Registra um frame recebido pelo pipe. Índices ainda fora da Shared Memory (jogo
    /// recém-aberto) entram com teto pequeno em no máximo `MAX_UNKNOWN_RINGS` filas, para um
    /// cliente inundando o pipe com índices inventados não crescer a memória.
    fn push_pipe_frame(&mut self, app: u32, us: u32, now: Instant) {
        // Índice fora da Shared Memory ou frametime 0 (sem delta): registro ignorado.
        if (app as usize) >= MAX_APPS || us == 0 || self.ignored.contains(app) {
            return;
        }
        if self.known.contains(app) {
            self.exact.entry(app).or_default().push(now, us);
        } else if let Some(r) = self.exact.get_mut(&app) {
            r.push_capped(now, us, UNKNOWN_FRAMES);
        } else if self
            .exact
            .keys()
            .filter(|&&i| !self.known.contains(i))
            .count()
            < MAX_UNKNOWN_RINGS
        {
            self.exact
                .entry(app)
                .or_default()
                .push_capped(now, us, UNKNOWN_FRAMES);
        }
    }

    /// Atualiza índices conhecidos/ignorados, poda anéis, escolhe o jogo em foco e devolve
    /// `(índice_do_jogo_em_apps, pid_desejado_para_etw)`.
    fn sync_apps(
        &mut self,
        apps: &[App],
        fg: Option<u32>,
        now: Instant,
    ) -> (Option<usize>, Option<u32>) {
        // Só os índices de apps acompanhados (os ignorados, como navegadores, não guardam 60 s
        // de frames).
        // The name match runs once per app per pass; everything below reads the bitset.
        self.ignored = apps
            .iter()
            .filter(|a| self.host_pid == Some(a.pid) || is_ignored(&self.ignored_names, &a.name))
            .map(|a| a.index)
            .collect();
        let ignored = self.ignored;
        // Janela completa (60 s) só para os MAX_KNOWN apps 3D com frames mais recentes: a
        // tabela do RTSS guarda apps fechados e, com uma Shared Memory falsa, até 256 entradas
        // (256 × 60 mil frames). Um jogo travado continua entre os mais recentes.
        let mut active: Vec<&App> = apps
            .iter()
            .filter(|a| a.api != 0 && !ignored.contains(a.index))
            .collect();
        // O app em primeiro plano sempre entra (pausado, ele envelhece mais que os outros).
        active.sort_by_key(|a| (Some(a.pid) != fg, a.age_ms.unwrap_or(u32::MAX)));
        active.truncate(MAX_KNOWN);
        self.known = active.iter().map(|a| a.index).collect();
        // Índice reaproveitado por outro app: os frames antigos não valem. Ring sem dono
        // (frames que chegaram antes desta amostra) fica com o app atual do índice.
        for a in &active {
            let ring = self.exact.entry(a.index).or_default();
            if ring.pid.is_some_and(|p| p != a.pid) {
                ring.frames.clear();
            }
            ring.pid = Some(a.pid);
        }
        let known = self.known;
        self.exact.retain(|&i, _| known.contains(i));
        self.approx
            .retain(|pid, _| apps.iter().any(|a| a.pid == *pid));
        for r in self.exact.values_mut().chain(self.approx.values_mut()) {
            r.prune(now);
        }
        let chosen = select_game_by(apps, fg, |a| ignored.contains(a.index));
        let chosen_idx = chosen.and_then(|g| apps.iter().position(|a| std::ptr::eq(a, g)));
        if let Some(g) = chosen {
            self.last_game = Some((g.pid, now));
        } else {
            // No game: the lows buffer is not used until one comes back.
            self.lows_scratch = Vec::new();
            // Só um app 3D ainda acompanhado (fora dos ignorados); expirado ou sumido, esquece.
            self.last_game = self.last_game.filter(|(pid, t)| {
                now.duration_since(*t) < ETW_HOLD
                    && apps
                        .iter()
                        .any(|a| a.pid == *pid && a.api != 0 && !ignored.contains(a.index))
            });
        }
        (chosen_idx, self.last_game.map(|(pid, _)| pid))
    }

    fn build_game(&mut self, g: &App, now: Instant) -> Game {
        // Exato enquanto o pipe trouxe frames na janela de atividade (um travamento de 1-2 s
        // não vira "approx." nem perde os lows exatos).
        let exact_recent = self
            .exact
            .get(&g.index)
            .is_some_and(|r| r.recent(now, EXACT_GRACE));
        // Por ETW, "agora" é o último instante que já chegou (a entrega atrasa ~100-200 ms).
        let t_etw = now.checked_sub(ETW_LAG).unwrap_or(now);
        let chain = if self.frames.pid == Some(g.pid) {
            self.frames.dominant(t_etw)
        } else {
            None
        };
        let source = match (chain, exact_recent) {
            (Some(_), _) => FrameSource::Etw,
            (None, true) => FrameSource::Pipe,
            (None, false) => FrameSource::Approx,
        };
        let approx = source == FrameSource::Approx;
        if approx && g.frametime_us > 0 {
            self.approx
                .entry(g.pid)
                .or_default()
                .push(now, g.frametime_us);
        }
        let etw_peak = chain
            .and_then(|k| self.frames.chains.get_mut(&k))
            .and_then(|c| c.peak.take());
        let (ring, t) = match source {
            FrameSource::Etw => (
                chain
                    .and_then(|k| self.frames.chains.get(&k))
                    .map(|c| &c.ring),
                t_etw,
            ),
            FrameSource::Pipe => (self.exact.get(&g.index), now),
            FrameSource::Approx => (self.approx.get(&g.pid), now),
        };
        let mut count = 0u64;
        let mut sum = 0u64;
        let mut lo_us = u32::MAX;
        let mut hi_us = 0u32;
        if let Some(r) = ring {
            for u in r.last_second(t).filter(|&u| u > 0) {
                count += 1;
                sum += u64::from(u);
                lo_us = lo_us.min(u);
                hi_us = hi_us.max(u);
            }
        }
        let (fps, frametime) = if approx {
            // FPS do período do RTSS; frametime: o instantâneo e os extremos das amostras.
            let cur = f64::from(g.frametime_us) / 1000.0;
            let (lo, hi) = if count > 0 {
                (f64::from(lo_us) / 1000.0, f64::from(hi_us) / 1000.0)
            } else {
                (cur, cur)
            };
            (positive(g.fps), positive(cur).map(|c| (c, lo, hi)))
        } else if count == 0 {
            let m = Missing::Neutral("no frames in the last second".into());
            (Err(m.clone()), Err(m))
        } else {
            let n = count as f64;
            let (lo, hi) = (f64::from(lo_us) / 1000.0, f64::from(hi_us) / 1000.0);
            let avg = sum as f64 / n / 1000.0;
            // Congelamento em andamento: o tempo desde o último frame conta no FPS (senão um
            // travamento de 900 ms mostraria o FPS do frame anterior a ele).
            let gap = ring.and_then(|r| r.frames.back()).map_or(0, |(at, _)| {
                t.saturating_duration_since(*at).as_micros() as u64
            });
            let stalled = gap > FREEZE_MIN_US && gap as f64 > 2.0 * avg * 1000.0;
            let span = sum + if stalled { gap } else { 0 };
            (
                positive(1e6 * n / span as f64),
                positive(avg).map(|a| (a, lo, hi)),
            )
        };
        let lows = cached_lows(
            &mut self.lows,
            &mut self.lows_scratch,
            g.pid,
            source,
            now,
            ring,
        );
        // Reais e apresentados na mesma janela (a do ETW, que chega atrasada).
        let framegen = if self.frames.pid == Some(g.pid) {
            // No modo aproximado a fila tem uma amostra por leitura, não um frame: o FPS dela.
            let presented = if approx {
                fps.as_ref().ok().copied().unwrap_or(0.0)
            } else if source == FrameSource::Etw {
                // Same ring and window (`t == t_etw`) as `count` above (ETW frames are never 0).
                count as f64
            } else {
                ring.map_or(0, |r| r.last_second(t_etw).count()) as f64
            };
            self.frames.framegen(t_etw, now, presented)
        } else {
            None
        };
        let gpu_time = match g.gpu {
            Some((active, frame)) if active > 0 && frame > 0 => {
                Ok((f64::from(active) / 1000.0, f64::from(frame) / 1000.0))
            }
            Some(_) => neutral("not available in this game"),
            None => neutral("needs RTSS shared memory 2.21+"),
        };
        let bound = match (&gpu_time, &frametime) {
            // Os dois tempos da mesma linha do RTSS (o frametime médio do pipe tem 1 s de
            // inércia e inverteria o veredito numa troca de cena).
            (Ok((active, frame)), Ok(_)) if *frame > 0.0 => Ok(if active / frame >= GPU_BOUND {
                "GPU"
            } else {
                "CPU"
            }),
            // O estado de quem falta (neutro num travamento curto) passa adiante.
            (Err(e), _) | (_, Err(e)) => Err(e.clone()),
            _ => fail("no frametime"),
        };
        // With frame generation the swap chain also presents the generated frames: CPU busy and
        // wait come from the game's own present markers (Reflex), one per real frame, or are
        // hidden when the game has none (a figure per presented frame would be wrong). Without
        // frame generation, DXGI swap-chain timings are preferred, falling back to Reflex present
        // markers for APIs without DXGI presents (such as Vulkan with Reflex).
        let same_pid = self.frames.pid == Some(g.pid);
        let cpu_time = if framegen.is_some() {
            same_pid.then(|| self.frames.app_cpu_time(t_etw)).flatten()
        } else {
            chain
                .and_then(|id| self.frames.cpu_time(id, t_etw))
                .or_else(|| same_pid.then(|| self.frames.app_cpu_time(t_etw)).flatten())
        };
        let render_latency_ms = same_pid
            .then(|| self.frames.render_latency(t_etw))
            .flatten();
        Game {
            pid: g.pid,
            name: g.name.clone(),
            api: api_name(g.api),
            resolution: match g.res {
                Some((x, y)) if x > 0 && y > 0 => Ok((x, y)),
                Some(_) => fail("resolution not reported by RTSS"),
                None => neutral("needs RTSS shared memory 2.20+"),
            },
            source,
            fps,
            framegen,
            frametime,
            lows,
            gpu_time,
            cpu_time,
            render_latency_ms,
            bound,
            peak_ms: {
                // Só o que chegou desde a publicação anterior deste jogo (outro jogo ou a 1ª
                // publicação: no máximo o último período, não 60 s de histórico).
                let floor = now.checked_sub(RTSS_PERIOD_MAX).unwrap_or(now);
                let since = match self.published.replace((g.pid, now)) {
                    Some((pid, t)) if pid == g.pid => Some(t.max(floor)),
                    _ => Some(floor),
                };
                // Pelo ETW os frames chegam atrasados: o pior é o que entrou desde a anterior.
                if source == FrameSource::Etw {
                    etw_peak.map(|us| f64::from(us) / 1000.0)
                } else {
                    ring.and_then(|r| {
                        r.frames
                            .iter()
                            .rev()
                            .take_while(|(at, _)| since.is_none_or(|s| *at > s))
                            .map(|(_, us)| *us)
                            .max()
                    })
                    .map(|us| f64::from(us) / 1000.0)
                }
            },
        }
    }

    fn clear_etw_peaks(&mut self) {
        for c in self.frames.chains.values_mut() {
            c.peak = None;
        }
    }
}

pub struct RtssCollector {
    view: Option<SharedView>,
    /// Se o RTSS deve ser iniciado quando ausente (modo normal; nunca no `--check`).
    start_rtss: bool,
    started_at: Option<Instant>,
    start_error: Option<String>,
    /// `Err(None)`: pipe desligado de propósito (`--check`); `Err(Some(e))`: falhou.
    pipe: Result<PipeServer, Option<String>>,
    /// Sessão ETW: `Err(None)` = desligada de propósito (`--check`); `Err(Some(e))` = falhou.
    etw: Result<etw::Session, Option<String>>,
    /// Falha ao ligar os providers para o jogo atual.
    etw_error: Option<String>,
    /// Last Shared Memory version and its status text (shared, not rebuilt every sample).
    version: Option<(u32, Arc<str>)>,
    tracker: FrameTracker,
}

impl RtssCollector {
    /// `pipe`: criar o servidor do pipe (só no modo normal: o `--check` não espera frames).
    pub fn new(start_rtss: bool, pipe: bool) -> Self {
        Self {
            view: None,
            start_rtss,
            started_at: None,
            start_error: None,
            pipe: if pipe {
                PipeServer::start().map_err(Some)
            } else {
                Err(None)
            },
            // Junto com o pipe: só no modo normal (o `--check` roda com a TUI aberta e não
            // pode parar a sessão dela).
            etw: if pipe {
                etw::Session::start().map_err(Some)
            } else {
                Err(None)
            },
            etw_error: None,
            version: None,
            tracker: {
                let mut t = FrameTracker::new(
                    crate::config::DEFAULT_RTSS_IGNORED
                        .iter()
                        .map(ToString::to_string)
                        .collect(),
                );
                t.host_pid = crate::terminal::portable_host_pid();
                t
            },
        }
    }

    /// Troca a lista de ignorados (do `config.toml`).
    pub fn with_ignored(mut self, list: Vec<String>) -> Self {
        self.tracker.ignored_names = list;
        self
    }

    /// Como `with_ignored`, com o coletor rodando: a próxima amostra refaz os índices
    /// conhecidos e ignorados com a lista nova.
    pub fn set_ignored(&mut self, list: Vec<String>) {
        self.tracker.ignored_names = list;
    }

    /// Atende o pipe até `deadline` (conclusões de conexão e leitura). Volta na hora se `stop`
    /// (evento manual) for sinalizado; devolve `true` nesse caso.
    #[expect(
        unsafe_code,
        reason = "waits on the stop event between pipe completions (WaitForSingleObject)"
    )]
    pub fn pump(&mut self, deadline: Instant, stop: HANDLE) -> bool {
        let Ok(pipe) = &mut self.pipe else {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let timeout = left.as_millis().min(u128::from(u32::MAX - 1)) as u32;
            // SAFETY: evento válido (dono: o motor, que espera esta thread terminar).
            return unsafe { WaitForSingleObject(stop, timeout) } == WAIT_OBJECT_0;
        };
        let tracker = &mut self.tracker;
        pipe.pump(deadline, stop, |app, us, at| {
            tracker.push_pipe_frame(app, us, at);
        })
    }

    /// Shared Memory aberta, ou o estado do RTSS (iniciando ou falha).
    fn open_view(&mut self) -> Result<&SharedView, Missing> {
        if self.view.is_none() {
            self.view = SharedView::open(SHM_NAME);
        }
        if let Some(v) = self.view.as_ref() {
            self.started_at = None;
            self.start_error = None;
            return Ok(v);
        }
        if !self.start_rtss {
            return Err(Missing::Fail("RTSS not running".into()));
        }
        // Nova tentativa de iniciar depois de `RTSS_START_RETRY`.
        if self
            .started_at
            .is_none_or(|t| t.elapsed() >= RTSS_START_RETRY)
        {
            self.started_at = Some(Instant::now());
            self.start_error = start_rtss().err();
        }
        if let Some(e) = &self.start_error {
            return Err(Missing::Fail(format!("RTSS not running: {e}").into()));
        }
        Err(
            if self
                .started_at
                .is_some_and(|t| t.elapsed() < RTSS_START_GRACE)
            {
                Missing::Neutral("starting RTSS".into())
            } else {
                Missing::Fail("RTSS not running (started, but no shared memory yet)".into())
            },
        )
    }

    /// Sem Shared Memory válida os índices do pipe não têm dono: descarta tudo.
    fn forget_frames(&mut self) {
        let now = Instant::now();
        self.tracker.reset(now);
        self.retarget(None, now);
    }

    /// Uma amostra: estado do RTSS e do jogo.
    pub fn sample(&mut self) -> Fps {
        let pipe = match &mut self.pipe {
            Ok(srv) => Ok(srv.rearm_and_status()),
            Err(Some(e)) => fail(e.clone()),
            Err(None) => neutral("not started in --check"),
        };
        let read = match self.open_view() {
            Ok(v) => read_apps(v),
            Err(missing) => {
                self.forget_frames();
                return Fps {
                    rtss: Err(missing.clone()),
                    pipe,
                    etw: self.etw_status(),
                    game: Err(missing),
                    hooked: Vec::new(),
                };
            }
        };
        let (apps, fg, ver) = match read {
            Ok(x) => x,
            Err(e) => {
                // 0xDEAD ou lixo: desmapeia e reconecta na próxima amostra.
                self.view = None;
                self.forget_frames();
                return Fps {
                    rtss: fail(e.clone()),
                    pipe,
                    etw: self.etw_status(),
                    game: fail(e),
                    hooked: Vec::new(),
                };
            }
        };
        let rtss = Ok(match &self.version {
            Some((v, text)) if *v == ver => Arc::clone(text),
            _ => {
                let text: Arc<str> = format!("shared memory {}.{}", ver >> 16, ver & 0xFFFF).into();
                self.version = Some((ver, Arc::clone(&text)));
                text
            }
        });
        let now = Instant::now();
        let (chosen_idx, target_pid) = self.tracker.sync_apps(&apps, fg, now);
        self.retarget(target_pid, now);
        self.ingest();
        let game = match chosen_idx {
            None => neutral("no 3D game in focus"),
            Some(i) => Ok(self.tracker.build_game(&apps[i], now)),
        };
        // O pior frame é "desde a publicação anterior": o que sobrou não passa para a próxima.
        self.tracker.clear_etw_peaks();
        let hooked = apps.iter().map(|a| a.pid).collect();
        Fps {
            rtss,
            pipe,
            etw: self.etw_status(),
            game,
            hooked,
        }
    }

    /// Desliga o ETW (testes da reserva: pipe e Shared Memory).
    #[cfg(test)]
    pub(crate) fn disable_etw(&mut self) {
        self.retarget(None, Instant::now());
        self.etw = Err(None);
    }

    /// Liga os providers do ETW para o jogo (ou desliga sem jogo).
    fn retarget(&mut self, pid: Option<u32>, now: Instant) {
        // Os frames só valem para o PID com os providers ligados de fato (falha ao ligar = sem
        // alvo, e o aquecimento recomeça quando ligar).
        let on = match &mut self.etw {
            Ok(s) => {
                self.etw_error = s.target(pid).err();
                self.etw_error.is_none()
            }
            Err(_) => false,
        };
        self.tracker
            .frames
            .retarget(if on { pid } else { None }, now);
    }

    fn ingest(&mut self) {
        let Ok(s) = &self.etw else {
            return;
        };
        let mut events = std::mem::take(&mut self.tracker.frames.scratch);
        // Descartes (caixa cheia) só acontecem numa inundação: os frames que chegaram valem.
        let dropped = s.drain(&mut events);
        if dropped > 0 {
            crate::debug::log("etw", &format!("dropped {dropped} events (inbox full)"));
        }
        // Relógios lidos juntos: a idade de cada evento vira um `Instant` sem desvio.
        let (now, qpc) = (Instant::now(), etw::qpc_now());
        self.tracker.frames.ingest(&mut events, qpc, s.freq(), now);
        self.tracker.frames.scratch = events;
    }

    fn etw_status(&self) -> Metric<&'static str> {
        match (&self.etw, &self.etw_error) {
            (Ok(_), None) => Ok("DXGI + Reflex markers"),
            (Ok(_), Some(e)) | (Err(Some(e)), _) => fail(e.clone()),
            (Err(None), _) => neutral("not started in --check"),
        }
    }
}

fn cached_lows(
    cache: &mut LowsCache,
    scratch: &mut Vec<u32>,
    pid: u32,
    source: FrameSource,
    now: Instant,
    ring: Option<&Ring>,
) -> Metric<(f64, f64)> {
    if let Some((t, p, a, v)) = &*cache
        && *p == pid
        && *a == source
        && now.duration_since(*t) < LOWS_EVERY
    {
        return v.clone();
    }
    let v = ring
        .and_then(|r| lows_into(scratch, r.frames.iter().map(|(_, us)| *us)))
        .map_or_else(|| neutral("waiting for samples"), Ok);
    *cache = Some((now, pid, source, v.clone()));
    v
}

fn positive(v: f64) -> Metric<f64> {
    if v.is_finite() && v > 0.0 {
        Ok(v)
    } else {
        neutral("no frames in the last second")
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::io::{AsRawHandle, OwnedHandle};

    use super::pipe::{PipeServer, decode_records};
    use super::shm::*;
    use super::*;

    /// The lows buffer is sized from the window up front, keeps its capacity for a steady
    /// window (no reallocation), and gives memory back when the window becomes much smaller.
    #[test]
    fn lows_scratch_reserves_and_shrinks() {
        let mut buf = Vec::new();
        let big = vec![16_667u32; 60_000];
        assert!(lows_into(&mut buf, big.iter().copied()).is_some());
        assert!(buf.capacity() >= 60_000 && buf.capacity() < 2 * 60_000);
        let cap = buf.capacity();
        let (_, n) = crate::alloc_count::allocations(|| {
            let _ = lows_into(&mut buf, big.iter().copied());
        });
        assert_eq!((n, buf.capacity()), (0, cap), "steady window reallocated");
        let small = vec![16_667u32; 500];
        let _ = lows_into(&mut buf, small.iter().copied());
        assert!((LOWS_SCRATCH_MIN..4 * LOWS_SCRATCH_MIN).contains(&buf.capacity()));
        assert_eq!(
            lows_into(&mut buf, small.iter().copied()),
            lows(small.iter().copied())
        );
    }

    fn app(index: u32, name: &str, api: u32, fps: f64, age: Option<u32>) -> App {
        App {
            index,
            pid: index + 100,
            name: name.into(),
            api,
            fps,
            age_ms: age,
            ..App::default()
        }
    }

    #[test]
    fn idade_sem_underflow() {
        assert_eq!(age_ms(1000, 0), None);
        assert_eq!(age_ms(1000, 900), Some(100));
        assert_eq!(age_ms(1000, 1001), Some(0));
        assert_eq!(age_ms(5, u32::MAX - 4), Some(10));
    }

    #[test]
    fn escolha_do_jogo() {
        let apps = vec![
            app(1, "spotifast.exe", 1, 100.0, Some(10)),
            app(2, "deadlock.exe", 6, 33.0, Some(40)),
            app(3, "outro.exe", 7, 120.0, Some(9000)),
            app(4, "semapi.exe", 0, 60.0, Some(10)),
        ];
        assert_eq!(
            select_game(&apps, Some(101), &defaults(), None).map(|a| a.index),
            Some(2)
        );
        assert_eq!(
            select_game(&apps, None, &defaults(), None).map(|a| a.index),
            Some(2)
        );
        assert_eq!(
            select_game(&apps[2..], None, &defaults(), None).map(|a| a.index),
            None
        );
        // Own portable Windows Terminal host PID is excluded even when the ignore list is empty.
        let wt_apps = vec![
            app(1, "WindowsTerminal.exe", 6, 120.0, Some(10)),
            app(2, "deadlock.exe", 6, 60.0, Some(20)),
        ];
        assert_eq!(
            select_game(&wt_apps, Some(101), &[], Some(101)).map(|a| a.index),
            Some(2)
        );
        assert!(select_game(&wt_apps[..1], Some(101), &[], Some(101)).is_none());
        // Roda a cada 250 ms com jogo: varredura única, sem `Vec` nem `String`.
        let ignored = defaults();
        let (chosen, n) = crate::alloc_count::allocations(|| {
            select_game(&apps, None, &ignored, Some(999)).map(|a| a.index)
        });
        assert_eq!((chosen, n), (Some(2), 0), "select_game alocou {n} vez(es)");
    }

    #[test]
    fn lows_basicos() {
        assert_eq!(lows([16_000u32; 50].into_iter()), None);
        assert_eq!(lows([0u32; 200].into_iter()), None);
        let mut s = vec![10_000u32; 990];
        s.extend([50_000u32; 10]);
        let (l1, l01) = lows(s.into_iter()).expect("lows");
        assert!((l1 - 20.0).abs() < 1e-9);
        assert!((l01 - 20.0).abs() < 1e-9);
    }

    /// Shared Memory sintética com o layout do header (v2.21 por padrão).
    fn shm(ver: u32, esize: usize, apps: &[(u32, &[u8], u32)]) -> Vec<u8> {
        const ARR: usize = 0x100;
        let mut b = vec![0u8; ARR + esize * apps.len().max(1)];
        let put = |b: &mut Vec<u8>, o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        put(&mut b, 0, RTSS_SIGNATURE);
        put(&mut b, OFF_VERSION, ver);
        put(&mut b, OFF_APP_ENTRY_SIZE, esize as u32);
        put(&mut b, OFF_APP_ARR_OFFSET, ARR as u32);
        put(&mut b, OFF_APP_ARR_SIZE, apps.len() as u32);
        put(
            &mut b,
            OFF_LAST_FOREGROUND_PID,
            apps.first().map_or(0, |a| a.0),
        );
        for (i, (pid, name, flags)) in apps.iter().enumerate() {
            let e = ARR + i * esize;
            put(&mut b, e + E_PID, *pid);
            b[e + E_NAME..e + E_NAME + name.len()].copy_from_slice(name);
            put(&mut b, e + E_FLAGS, *flags);
            put(&mut b, e + E_FRAME_TIME, 6944);
            if esize >= E_RES_Y + 4 {
                put(&mut b, e + E_RES_X, 2560);
                put(&mut b, e + E_RES_Y, 1440);
            }
            if esize >= E_GPU_FRAME + 4 {
                put(&mut b, e + E_GPU_ACTIVE, 5200);
                put(&mut b, e + E_GPU_FRAME, 6800);
            }
        }
        b
    }

    const ENTRY_V221: usize = 12416;

    #[test]
    fn shared_memory_v2_21() {
        let b = shm(
            V2_21,
            ENTRY_V221,
            &[
                (4242, br"C:\Games\deadlock.exe", 0x6),
                (0, b"", 0), // entrada vazia: ignorada
                (1784, b"dwm.exe", 0x7),
            ],
        );
        let (apps, fg, ver) = read_apps(&SharedView::from_bytes(&b)).expect("leitura");
        assert_eq!(ver, V2_21);
        assert_eq!(fg, Some(4242));
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].name, "deadlock.exe");
        assert_eq!(apps[0].index, 0);
        assert_eq!(
            apps[1].index, 2,
            "o índice é a posição no array (= dwApp do pipe)"
        );
        assert_eq!(apps[0].res, Some((2560, 1440)));
        assert_eq!(apps[0].gpu, Some((5200, 6800)));
        assert_eq!(apps[0].frametime_us, 6944);
    }

    /// A Shared Memory é escrita por outro processo (e pode ser criada por um processo sem
    /// elevação no lugar do RTSS): qualquer conteúdo vira erro ou apps coerentes.
    #[test]
    fn fuzz_shared_memory() {
        // Período de FPS preenchido (agora - 500 ms .. agora, 72 frames): o cálculo do FPS e da
        // idade é exercitado, não só o caso "sem período".
        // Relógio fixo (o mesmo na leitura): a semente reproduz a falha em qualquer máquina.
        const NOW: u32 = 10_000;
        let timed = |mut b: Vec<u8>, esize: usize, n: usize| {
            for i in 0..n {
                let e = 0x100 + i * esize;
                for (o, v) in [(E_TIME0, NOW - 500), (E_TIME1, NOW), (E_FRAMES, 72)] {
                    b[e + o..e + o + 4].copy_from_slice(&v.to_le_bytes());
                }
            }
            b
        };
        let seeds = [
            timed(
                shm(
                    V2_21,
                    ENTRY_V221,
                    &[(4242, br"C:\g\a.exe", 6), (7, b"b.exe", 7)],
                ),
                ENTRY_V221,
                2,
            ),
            timed(
                shm(0x0002_000F, E_FRAME_TIME + 4, &[(10, b"old.exe", 5)]),
                E_FRAME_TIME + 4,
                1,
            ),
            timed(
                shm(V2_20, E_RES_Y + 4, &[(11, b"mid.exe", 5), (0, b"", 0)]),
                E_RES_Y + 4,
                2,
            ),
            // Entradas pequenas e muitas (a maior parte dos bytes é cabeçalho e campos lidos).
            timed(
                shm(V2_21, E_FRAME_TIME + 4, &[(1u32, &b"x.exe"[..], 6u32); 8]),
                E_FRAME_TIME + 4,
                8,
            ),
        ];
        let ignored = defaults();
        crate::fuzz::run("shared_memory", &seeds, 32 * 1024, |r, b| {
            let mut b = b.to_vec();
            // Metade das entradas com a assinatura certa: as mutações chegam ao resto.
            if b.len() >= 4 && r.chance(2) {
                b[..4].copy_from_slice(&RTSS_SIGNATURE.to_le_bytes());
            }
            let view = SharedView::from_bytes(&b);
            let read = read_apps_at(&view, || NOW);
            // `hooked_now` reads only the PIDs: same entries, same verdict.
            assert_eq!(
                hooked_pids(&view),
                read.as_ref()
                    .map(|(apps, _, _)| apps.iter().map(|a| a.pid).collect())
                    .map_err(Clone::clone)
            );
            let Ok((apps, fg, ver)) = read else {
                return;
            };
            assert_eq!(ver >> 16, 2);
            assert!(ver >= V2_16 || fg.is_none());
            assert!(apps.len() <= MAX_APPS);
            for a in &apps {
                assert!(a.pid != 0 && (a.index as usize) < MAX_APPS);
                assert!(a.fps.is_finite() && a.fps >= 0.0);
                // O nome vem de um processo qualquer: nunca chega com controles ao terminal.
                assert!(!a.name.contains('\\') && !a.name.chars().any(char::is_control));
                assert!(ver >= V2_20 || a.res.is_none());
                assert!(ver >= V2_21 || a.gpu.is_none());
            }
            if let Some(g) = select_game(&apps, fg, &ignored, None) {
                assert!(g.api != 0 && g.age_ms.is_some_and(|m| m < ACTIVE_MS));
                assert!(!is_ignored(&ignored, &g.name));
            }
        });
    }

    /// O pipe aceita escrita de processos sem elevação: mensagens quaisquer, partidas em
    /// pedaços quaisquer, mantêm os tetos (filas desconhecidas, frames, sobra < 8 bytes).
    #[test]
    fn fuzz_pipe() {
        let rec = |app: u32, us: u32| {
            let mut v = app.to_le_bytes().to_vec();
            v.extend(us.to_le_bytes());
            v
        };
        let mut seed = rec(0, 6944);
        seed.extend(rec(3, 16_000));
        seed.extend(rec(200, 1));
        let mut tr = FrameTracker::new(Vec::new());
        tr.known = [0, 1].into_iter().collect();
        tr.ignored = [1].into_iter().collect();
        let mut carry = Vec::new();
        crate::fuzz::run("pipe", &[seed], 512, |r, b| {
            // Recomeça de vez em quando: as filas desconhecidas voltam a ser criadas (o ramo
            // do teto não fica sempre cheio) e a conferência abaixo não varre 90 mil frames.
            if r.chance(64) {
                tr.exact.clear();
                carry.clear();
            }
            let complete = r.chance(2);
            let now = Instant::now();
            decode_records(&mut carry, b, complete, |app, us| {
                tr.push_pipe_frame(app, us, now);
            });
            assert!(carry.len() < 8);
            assert!(!complete || carry.is_empty());
            let unknown = tr.exact.keys().filter(|&&i| !tr.known.contains(i)).count();
            assert!(unknown <= MAX_UNKNOWN_RINGS);
            for (&i, ring) in &tr.exact {
                assert!((i as usize) < MAX_APPS && !tr.ignored.contains(i));
                let cap = if tr.known.contains(i) {
                    MAX_FRAMES
                } else {
                    UNKNOWN_FRAMES
                };
                assert!(ring.frames.len() <= cap);
                assert!(ring.frames.iter().all(|&(_, us)| us > 0));
            }
        });
    }

    #[test]
    fn fuzz_lows() {
        // Até ~1100 amostras: passa pelas duas regras do 0,1% (abaixo e acima de 1000).
        crate::fuzz::run("lows", &[], 4400, |_, b| {
            let s = b.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c));
            if let Some((l1, l01)) = lows(s) {
                assert!(l1.is_finite() && l01.is_finite() && l1 > 0.0 && l01 > 0.0);
                assert!(l01 <= l1 + 1e-9, "0,1% low acima do 1% low");
            }
        });
    }

    #[test]
    fn shared_memory_antiga_sem_campos_novos() {
        // v2.15: sem primeiro plano, resolução e tempo de GPU; entrada no tamanho antigo.
        let b = shm(0x0002_000F, E_FRAME_TIME + 4, &[(10, b"old.exe", 0x5)]);
        let (apps, fg, _) = read_apps(&SharedView::from_bytes(&b)).expect("leitura");
        assert_eq!(fg, None);
        assert_eq!(apps[0].res, None);
        assert_eq!(apps[0].gpu, None);
    }

    #[test]
    fn shared_memory_invalida_e_erro() {
        let ok = shm(V2_21, ENTRY_V221, &[(1, b"a.exe", 1)]);
        let read = |b: &[u8]| read_apps(&SharedView::from_bytes(b)).map(|_| ());
        // RTSS fechando.
        let mut dead = ok.clone();
        dead[..4].copy_from_slice(&RTSS_DEAD.to_le_bytes());
        assert_eq!(read(&dead), Err("RTSS is shutting down".into()));
        // Assinatura errada e versão 1.x.
        let mut sig = ok.clone();
        sig[..4].copy_from_slice(&0x1234u32.to_le_bytes());
        assert!(read(&sig).is_err());
        let mut v1 = ok.clone();
        v1[OFF_VERSION..OFF_VERSION + 4].copy_from_slice(&0x0001_0005u32.to_le_bytes());
        assert!(read(&v1).is_err());
        // Entrada menor que o mínimo.
        let mut small = ok.clone();
        small[OFF_APP_ENTRY_SIZE..OFF_APP_ENTRY_SIZE + 4].copy_from_slice(&16u32.to_le_bytes());
        assert!(read(&small).is_err());
        // Array além do fim da região (e offset que estoura na multiplicação).
        let mut far = ok.clone();
        far[OFF_APP_ARR_OFFSET..OFF_APP_ARR_OFFSET + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read(&far).is_err());
        let mut many = ok.clone();
        many[OFF_APP_ARR_SIZE..OFF_APP_ARR_SIZE + 4].copy_from_slice(&200u32.to_le_bytes());
        assert!(read(&many).is_err());
        // Header cortado.
        assert!(read(&ok[..10]).is_err());
    }

    #[test]
    fn nome_com_controles_nao_chega_ao_terminal() {
        let b = shm(V2_21, ENTRY_V221, &[(1, b"ev\x1b[2Jil\x9b.exe", 1)]);
        let (apps, _, _) = read_apps(&SharedView::from_bytes(&b)).expect("leitura");
        assert!(
            !apps[0].name.chars().any(char::is_control),
            "{:?}",
            apps[0].name
        );
    }

    /// Servidor do pipe real com um nome de teste e clientes falsos (sem RTSS nem jogo): os
    /// registros chegam inteiros, inclusive partidos em mensagens; a 9ª conexão é recusada
    /// (as 8 instâncias são todas nossas); o evento de parada interrompe a espera na hora.
    #[test]
    #[expect(
        unsafe_code,
        reason = "test-only: stop event for the pipe server thread"
    )]
    fn servidor_do_pipe_com_clientes_falsos() {
        use std::io::Write;
        use std::os::windows::io::FromRawHandle;
        let name = format!(r"\\.\pipe\wintop_test_{}", std::process::id());
        let mut c = RtssCollector::new(false, false);
        c.pipe = PipeServer::start_named(&name).map_err(Some);
        assert!(c.pipe.is_ok(), "{:?}", c.pipe.as_ref().err());
        // SAFETY: evento sem nome; o handle passa a ter dono na hora.
        let ev = unsafe {
            OwnedHandle::from_raw_handle(
                windows::Win32::System::Threading::CreateEventW(None, true, false, None)
                    .expect("evento")
                    .0,
            )
        };
        let stop = HANDLE(ev.as_raw_handle());
        let rec = |app: u32, us: u32| [app.to_le_bytes(), us.to_le_bytes()].concat();
        let open = || std::fs::OpenOptions::new().write(true).open(&name);
        let mut a = open().expect("cliente 1");
        let mut b = open().expect("cliente 2");
        // 100 frames do app 3 num cliente; 50 do app 5 em outro, numa mensagem só.
        for _ in 0..100 {
            a.write_all(&rec(3, 7000)).expect("escrita");
        }
        let many: Vec<u8> = (0..50).flat_map(|_| rec(5, 16_000)).collect();
        b.write_all(&many).expect("escrita");
        // 8 instâncias: com 2 em uso, mais 6 conectam e a 9ª é recusada.
        let extra: Vec<_> = (0..6).map(|_| open().expect("cliente extra")).collect();
        assert!(open().is_err(), "9ª conexão recusada");
        c.pump(Instant::now() + Duration::from_millis(300), stop);
        assert_eq!(c.tracker.exact.get(&3).map(|r| r.frames.len()), Some(100));
        assert_eq!(c.tracker.exact.get(&5).map(|r| r.frames.len()), Some(50));
        drop(extra);
        // Parada: o pump volta na hora mesmo com prazo longo.
        // SAFETY: evento válido.
        unsafe {
            let _ = windows::Win32::System::Threading::SetEvent(stop);
        }
        let t = Instant::now();
        assert!(c.pump(Instant::now() + Duration::from_secs(10), stop));
        assert!(
            t.elapsed() < Duration::from_millis(200),
            "{:?}",
            t.elapsed()
        );
    }

    /// Eventos sintéticos: `fps` Present por segundo (um real a cada `fg`, multiplicador
    /// `mult`) durante `secs`, terminando agora. QPC em µs (frequência 1 MHz).
    fn etw_frames(fps: u32, fg: u32, mult: Option<u32>, secs: u32) -> (EtwFrames, Instant) {
        let mut f = EtwFrames::default();
        let now = Instant::now();
        f.retarget(Some(7), now);
        f.since = now.checked_sub(Duration::from_secs(u64::from(secs) + 1));
        let n = fps * secs;
        let step = 1_000_000 / i64::from(fps);
        let now_qpc = 1_000_000_000i64;
        let mut ev = Vec::new();
        for i in 0..n {
            let qpc = now_qpc - i64::from(n - i) * step;
            let e = |kind| etw::Event {
                pid: 7,
                tid: 1,
                qpc,
                kind,
            };
            ev.push(e(etw::Kind::Present { swapchain: 1 }));
            if i % fg == 0 {
                ev.push(e(etw::Kind::SimStart { frame_id: None }));
                if let Some(m) = mult {
                    ev.push(e(etw::Kind::Multiplier(m)));
                }
            }
        }
        // Outro PID e um evento fora de ordem: ignorados.
        ev.push(etw::Event {
            pid: 8,
            tid: 1,
            qpc: now_qpc,
            kind: etw::Kind::SimStart { frame_id: None },
        });
        ev.push(etw::Event {
            pid: 7,
            tid: 1,
            qpc: now_qpc - 3 * step * i64::from(n),
            kind: etw::Kind::Present { swapchain: 1 },
        });
        f.ingest(&mut ev, now_qpc, 1_000_000, now);
        (f, now)
    }

    #[test]
    fn frame_gen_pela_contagem_na_mesma_janela() {
        let t = |now: Instant| now - ETW_LAG;
        let presented =
            |f: &EtwFrames, now: Instant| f.chains[&1].ring.last_second(t(now)).count() as f64;
        // 4x informado: real = 1/4 dos apresentados, razão efetiva ~4x.
        let (f, now) = etw_frames(200, 4, Some(4), 3);
        let p = presented(&f, now);
        let fg = f.framegen(t(now), now, p).expect("frame gen 4x");
        assert_eq!(fg.multiplier, Some(4));
        assert!((fg.real_fps - 50.0).abs() <= 1.0, "{fg:?}");
        assert_eq!(fg.ratio_text().as_deref(), Some("4x"));
        assert!((199.0..=201.0).contains(&p), "{p}");
        // Razão dinâmica (MFG dinâmico: multiplicador nominal 4, mas efetivo ~2.5x).
        let dyn_fg = crate::model::FrameGen {
            real_fps: 60.0,
            multiplier: Some(4),
            effective: Some(2.5),
        };
        assert_eq!(dyn_fg.ratio_text().as_deref(), Some("2.5x"));
        let near_int = crate::model::FrameGen {
            real_fps: 50.0,
            multiplier: Some(4),
            effective: Some(3.96),
        };
        assert_eq!(near_int.ratio_text().as_deref(), Some("4x"));
        // Fila do ETW em ordem de tempo, mesmo com o evento fora de ordem.
        let ring = &f.chains[&1].ring.frames;
        assert!(
            ring.iter()
                .zip(ring.iter().skip(1))
                .all(|(a, b)| a.0 <= b.0)
        );
        assert!(ring.iter().all(|&(_, us)| us == 5000));
        // Reflex sem frame gen, com 1 informado: nada.
        let (f, now) = etw_frames(100, 1, Some(1), 3);
        assert_eq!(f.framegen(t(now), now, presented(&f, now)), None);
        // Sem multiplicador: pela razão (2x sim; 1x não).
        let (f, now) = etw_frames(120, 2, None, 3);
        let fg = f.framegen(t(now), now, presented(&f, now));
        assert!(fg.is_some_and(|g| g.multiplier.is_none() && (g.real_fps - 60.0).abs() <= 1.0));
        let (f, now) = etw_frames(120, 1, None, 3);
        assert_eq!(f.framegen(t(now), now, presented(&f, now)), None);
        // Aquecimento (menos de 1 s completo desde a troca de jogo): ainda não diz nada, num
        // caso que daria frame gen sem a guarda.
        let (mut f, now) = etw_frames(200, 4, Some(4), 3);
        let p = presented(&f, now);
        assert!(f.framegen(t(now), now, p).is_some());
        f.since = Some(now - Duration::from_millis(500));
        assert_eq!(f.framegen(t(now), now, p), None);
        // Swap chain cujos frames ainda não alcançaram o corte do ETW não é a principal.
        let (f, now) = etw_frames(100, 1, None, 3);
        assert_eq!(f.dominant(t(now)), Some(1));
        let first = f.chains[&1]
            .ring
            .frames
            .front()
            .map(|x| x.0)
            .expect("frames");
        assert_eq!(f.dominant(first - Duration::from_millis(1)), None);
    }

    #[test]
    fn frame_gen_por_intel_presentmon() {
        let now = Instant::now();
        let t = now - ETW_LAG;
        let now_qpc = 10_000_000i64;
        let run = |fps: u32, kinds: &[fn(u32) -> Vec<etw::Kind>]| -> (EtwFrames, f64) {
            let mut f = EtwFrames::default();
            f.retarget(Some(7), now - Duration::from_secs(3));
            let n = fps * 3;
            let step = 1_000_000 / i64::from(fps);
            let mut ev = Vec::new();
            for i in 0..n {
                let qpc = now_qpc - step * i64::from(n - 1 - i);
                ev.push(etw::Event {
                    pid: 7,
                    tid: 1,
                    qpc,
                    kind: etw::Kind::Present { swapchain: 1 },
                });
                for emit in kinds {
                    for kind in emit(i) {
                        ev.push(etw::Event {
                            pid: 7,
                            tid: 1,
                            qpc,
                            kind,
                        });
                    }
                }
            }
            f.ingest(&mut ev, now_qpc, 1_000_000, now);
            let p = f.chains[&1].ring.last_second(t).count() as f64;
            (f, p)
        };
        // 1. Intel XeSS-FG (STALKER 2): sem PCL, 50% Orig + 50% XeFG.
        let xess: fn(u32) -> Vec<etw::Kind> = |i| {
            vec![etw::Kind::PmFrame {
                generated: i % 2 == 1,
            }]
        };
        let (f, p) = run(100, &[xess]);
        let fg = f.framegen(t, now, p).expect("XeSS-FG");
        assert!((fg.real_fps - 50.0).abs() <= 1.0, "{fg:?}");
        assert_eq!(fg.ratio_text().as_deref(), Some("2x"));
        // 2. FSR Frame Interpolation sem Reflex: apenas PmSimStart (metade dos Presents).
        let fsr_no_pcl: fn(u32) -> Vec<etw::Kind> = |i| {
            if i % 2 == 0 {
                vec![etw::Kind::PmSimStart]
            } else {
                vec![]
            }
        };
        let (f, p) = run(160, &[fsr_no_pcl]);
        let fg = f.framegen(t, now, p).expect("FSR FG sem PCL");
        assert!((fg.real_fps - 80.0).abs() <= 1.0, "{fg:?}");
        assert_eq!(fg.ratio_text().as_deref(), Some("2x"));
        // 3. FSR Frame Interpolation COM Reflex + Intel-PresentMon juntos (STALKER 2): não pode
        //    somar PCL SimStart + PmSimStart (daria 160/160 = sem FG).
        let fsr_both: fn(u32) -> Vec<etw::Kind> = |i| {
            if i % 2 == 0 {
                vec![
                    etw::Kind::SimStart { frame_id: None },
                    etw::Kind::PmSimStart,
                ]
            } else {
                vec![]
            }
        };
        let (f, p) = run(160, &[fsr_both]);
        let fg = f.framegen(t, now, p).expect("FSR FG com PCL + PM");
        assert!((fg.real_fps - 80.0).abs() <= 1.0, "{fg:?}");
        assert_eq!(fg.ratio_text().as_deref(), Some("2x"));
        // 4. FG desligado com Intel-PresentMon ativo (só Original + PmSimStart 1:1): None.
        let no_fg: fn(u32) -> Vec<etw::Kind> = |_| {
            vec![
                etw::Kind::PmFrame { generated: false },
                etw::Kind::PmSimStart,
            ]
        };
        let (f, p) = run(100, &[no_fg]);
        assert_eq!(f.framegen(t, now, p), None);
    }

    fn defaults() -> Vec<String> {
        crate::config::DEFAULT_RTSS_IGNORED
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    fn all_known() -> Slots {
        (0..MAX_APPS as u32).collect()
    }

    #[test]
    fn slots_cover_every_app_index_and_ignore_the_rest() {
        let mut s: Slots = [0, 63, 64, 255].into_iter().collect();
        for i in 0..MAX_APPS as u32 {
            assert_eq!(s.contains(i), [0, 63, 64, 255].contains(&i), "{i}");
        }
        s.insert(256);
        s.insert(u32::MAX);
        assert!(!s.contains(256) && !s.contains(u32::MAX));
        s.clear();
        assert!((0..MAX_APPS as u32).all(|i| !s.contains(i)));
    }

    #[test]
    fn indices_desconhecidos_tem_teto() {
        let mut tr = FrameTracker::new(Vec::new());
        tr.known = [3].into_iter().collect();
        let mut carry = Vec::new();
        // Um cliente inunda 200 índices inventados com 10 mil frames cada.
        let mut data = Vec::new();
        for app in 0..200u32 {
            for _ in 0..50 {
                data.extend(app.to_le_bytes());
                data.extend(1000u32.to_le_bytes());
            }
        }
        let now = Instant::now();
        for _ in 0..200 {
            decode_records(&mut carry, &data, true, |app, us| {
                tr.push_pipe_frame(app, us, now);
            });
        }
        let unknown: Vec<_> = tr
            .exact
            .keys()
            .filter(|&&i| !tr.known.contains(i))
            .collect();
        assert!(unknown.len() <= MAX_UNKNOWN_RINGS, "{}", unknown.len());
        assert!(tr.exact.values().all(|r| r.frames.len() <= MAX_FRAMES));
        assert!(
            tr.exact
                .iter()
                .filter(|&(&i, _)| !tr.known.contains(i))
                .all(|(_, r)| r.frames.len() <= UNKNOWN_FRAMES)
        );
        // O índice conhecido guarda tudo.
        assert_eq!(tr.exact[&3].frames.len(), 200 * 50);
    }

    #[test]
    fn registros_partidos_entre_mensagens() {
        let mut tr = FrameTracker::new(Vec::new());
        tr.known = all_known();
        let mut carry = Vec::new();
        let mut rec = 7u32.to_le_bytes().to_vec();
        rec.extend(16_000u32.to_le_bytes());
        let now = Instant::now();
        decode_records(&mut carry, &rec[..5], false, |app, us| {
            tr.push_pipe_frame(app, us, now);
        }); // ERROR_MORE_DATA no meio
        decode_records(&mut carry, &rec[5..], true, |app, us| {
            tr.push_pipe_frame(app, us, now);
        });
        let got: Vec<u32> = tr.exact[&7].frames.iter().map(|(_, us)| *us).collect();
        assert_eq!(got, vec![16_000]);
        decode_records(&mut carry, &rec[..3], true, |app, us| {
            tr.push_pipe_frame(app, us, now);
        }); // malformada: descartada
        assert!(carry.is_empty());
        // Índice fora da Shared Memory é ignorado.
        let mut bad = 9999u32.to_le_bytes().to_vec();
        bad.extend(1u32.to_le_bytes());
        decode_records(&mut carry, &bad, true, |app, us| {
            tr.push_pipe_frame(app, us, now);
        });
        assert!(!tr.exact.contains_key(&9999));
    }

    /// With no split message pending, records are decoded straight from the read buffer: no
    /// copy into `carry` and no allocation; a trailing partial record of a split message is the
    /// only thing kept.
    #[test]
    fn decode_records_fast_path_does_not_allocate() {
        let data: Vec<u8> = (0..512u32)
            .flat_map(|i| [i.to_le_bytes(), (1000 + i).to_le_bytes()].concat())
            .collect();
        let mut carry = Vec::new();
        let mut sum = 0u64;
        let ((), n) = crate::alloc_count::allocations(|| {
            decode_records(&mut carry, &data, true, |app, us| {
                sum += u64::from(app) + u64::from(us);
            });
            decode_records(&mut carry, &data, false, |app, us| {
                sum += u64::from(app) + u64::from(us);
            });
        });
        assert_eq!(n, 0, "decode_records allocated {n} time(s)");
        assert!(carry.is_empty());
        assert_eq!(sum, 2 * (0..512u64).map(|i| 1000 + 2 * i).sum::<u64>());
        // Split in the middle of a record: the tail waits in `carry` and completes next read.
        let mut got = Vec::new();
        decode_records(&mut carry, &data[..13], false, |a, u| got.push((a, u)));
        assert_eq!(carry.len(), 5);
        decode_records(&mut carry, &data[13..24], true, |a, u| got.push((a, u)));
        assert_eq!(got, vec![(0, 1000), (1, 1001), (2, 1002)]);
        assert!(carry.is_empty());
    }

    #[test]
    fn frametime_zero_ignorado() {
        let mut tr = FrameTracker::new(Vec::new());
        tr.known = all_known();
        let mut carry = Vec::new();
        let mut rec = 3u32.to_le_bytes().to_vec();
        rec.extend(0u32.to_le_bytes());
        let now = Instant::now();
        decode_records(&mut carry, &rec, true, |app, us| {
            tr.push_pipe_frame(app, us, now);
        });
        assert!(!tr.exact.contains_key(&3));
    }

    #[test]
    fn janela_e_ultimo_segundo() {
        let mut r = Ring::default();
        let t0 = Instant::now();
        r.push(t0, 10_000);
        r.push(t0 + Duration::from_secs(30), 20_000);
        r.push(t0 + Duration::from_secs(61), 30_000);
        let now = t0 + Duration::from_secs(61);
        r.prune(now);
        assert_eq!(r.frames.len(), 2); // o de t0 saiu da janela de 60 s
        assert_eq!(r.last_second(now).collect::<Vec<_>>(), vec![30_000]);
        // Teto de frames: um cliente inundando não cresce sem limite.
        let mut big = Ring::default();
        for i in 0..(MAX_FRAMES + 10) {
            big.push(now, i as u32 + 1);
        }
        assert_eq!(big.frames.len(), MAX_FRAMES);
        assert_eq!(big.frames.front().map(|f| f.1), Some(11));
        assert!(r.recent(now, Duration::from_secs(2)));
        assert!(!r.recent(now + Duration::from_secs(3), Duration::from_secs(2)));
    }

    #[test]
    fn frame_tracker_prioridade_congelamento_troca_e_peak() {
        let mut tr = FrameTracker::new(defaults());
        let t0 = Instant::now();
        let mut g = app(0, "game.exe", 6, 100.0, Some(10));
        g.frametime_us = 10_000;
        let apps = vec![g.clone()];

        // 1) Sem pipe nem ETW -> Approx.
        let (idx, target) = tr.sync_apps(&apps, Some(g.pid), t0);
        assert_eq!((idx, target), (Some(0), Some(g.pid)));
        let out = tr.build_game(&apps[0], t0);
        assert_eq!(out.source, FrameSource::Approx);
        assert_eq!(out.fps, Ok(100.0));

        // 2) Chegam frames no pipe (100 FPS = 10 ms) -> assume Pipe como fonte.
        let t1 = t0 + Duration::from_secs(2);
        for i in 0..100 {
            let at = t1 - Duration::from_millis(1000 - i * 10);
            tr.push_pipe_frame(0, if i == 90 { 35_000 } else { 10_000 }, at);
        }
        let (idx, _) = tr.sync_apps(&apps, Some(g.pid), t1);
        assert_eq!(idx, Some(0));
        let out = tr.build_game(&apps[0], t1);
        assert_eq!(out.source, FrameSource::Pipe);
        assert_eq!(out.peak_ms, Some(35.0));

        // Congelamento de 500 ms (gap > 2x avg) reduz o FPS em vez de congelar no antigo.
        let t_stall = t1 + Duration::from_millis(500);
        let stalled = tr.build_game(&apps[0], t_stall);
        assert_eq!(stalled.source, FrameSource::Pipe);
        assert!(stalled.fps.as_ref().unwrap() < &80.0, "{:?}", stalled.fps);

        // 1,5 s sem frames: dentro de EXACT_GRACE continua Pipe, mas reporta "no frames".
        let t_freeze = t1 + Duration::from_millis(1500);
        let frozen = tr.build_game(&apps[0], t_freeze);
        assert_eq!(frozen.source, FrameSource::Pipe);
        assert_eq!(frozen.fps, neutral("no frames in the last second"));

        // 3) ETW toma prioridade sobre Pipe e calcula MFG dinâmico.
        let t2 = t1 + Duration::from_secs(5);
        tr.frames.retarget(Some(g.pid), t2 - Duration::from_secs(3));
        let now_qpc = 10_000_000i64;
        let mut ev = Vec::new();
        for i in 0..300u32 {
            let qpc = now_qpc - i64::from(300 - i) * 5_000; // 200 FPS
            ev.push(etw::Event {
                pid: g.pid,
                tid: 1,
                qpc,
                kind: etw::Kind::Present { swapchain: 1 },
            });
            if i % 3 == 0 {
                ev.push(etw::Event {
                    pid: g.pid,
                    tid: 1,
                    qpc,
                    kind: etw::Kind::SimStart { frame_id: None },
                });
                ev.push(etw::Event {
                    pid: g.pid,
                    tid: 1,
                    qpc,
                    kind: etw::Kind::Multiplier(3),
                });
            }
        }
        tr.frames.ingest(&mut ev, now_qpc, 1_000_000, t2);
        let out = tr.build_game(&apps[0], t2);
        assert_eq!(out.source, FrameSource::Etw);
        let fg = out.framegen.expect("MFG 3x");
        assert_eq!(fg.ratio_text().as_deref(), Some("3x"));

        // 4) Sem jogo ativo por < ETW_HOLD: mantém target ETW do último jogo.
        let mut idle_app = g.clone();
        idle_app.age_ms = Some(ACTIVE_MS + 500);
        let (idx, hold_target) = tr.sync_apps(&[idle_app], None, t2 + Duration::from_secs(2));
        assert_eq!(idx, None);
        assert_eq!(hold_target, Some(g.pid));
        // Após ETW_HOLD: solta o alvo ETW.
        let (_, expired_target) = tr.sync_apps(&[], None, t2 + ETW_HOLD + Duration::from_secs(1));
        assert_eq!(expired_target, None);
    }

    #[test]
    fn etw_cpu_busy_wait_and_reflex_render_latency() {
        let now = Instant::now();
        let t_etw = now - ETW_LAG;
        let freq = 1_000_000i64; // 1 tick = 1 us
        let now_qpc = 50_000_000i64;
        let mut f = EtwFrames::default();
        f.retarget(Some(42), now - Duration::from_secs(3));

        // 100 FPS (10 ms/frame): 6.5 ms CPU busy + 3.5 ms CPU wait; Reflex latency = 14.0 ms
        // across pipelined frames (FrameIDs overlap in flight).
        let mut ev = Vec::new();
        for i in 0..200u64 {
            let base = now_qpc - (200 - i) as i64 * 10_000;
            let fid = i + 1;
            // Reflex SIMULATION_START at base - 10_500 us; PRESENT_END at base + 3_500 us -> 14.0 ms
            ev.push(etw::Event {
                pid: 42,
                tid: 10,
                qpc: base - 10_500,
                kind: etw::Kind::SimStart {
                    frame_id: Some(fid),
                },
            });
            ev.push(etw::Event {
                pid: 42,
                tid: 10,
                qpc: base,
                kind: etw::Kind::Present { swapchain: 9 },
            });
            ev.push(etw::Event {
                pid: 42,
                tid: 10,
                qpc: base + 3_500,
                kind: etw::Kind::PresentStop { ok: true },
            });
            ev.push(etw::Event {
                pid: 42,
                tid: 10,
                qpc: base + 3_500,
                kind: etw::Kind::PresentEnd { frame_id: fid },
            });
        }
        // Failed Present_Stop on another thread must not corrupt the chain.
        ev.push(etw::Event {
            pid: 42,
            tid: 99,
            qpc: now_qpc - 500,
            kind: etw::Kind::PresentStop { ok: false },
        });
        f.ingest(&mut ev, now_qpc, freq, now);

        let (busy, wait) = f.cpu_time(9, t_etw).expect("CPU busy/wait");
        assert!((busy - 6.5).abs() < 0.05, "busy={busy}");
        assert!((wait - 3.5).abs() < 0.05, "wait={wait}");

        let lat = f.render_latency(t_etw).expect("Reflex render latency");
        assert!((lat - 14.0).abs() < 0.05, "lat={lat}");
    }

    /// DLSS frame generation 3x at 60 real FPS: the swap chain presents 180 frames a second (the
    /// generated ones included), so DXGI busy/wait follows the 5.6 ms presentation cadence. The
    /// Reflex present markers, one pair per real frame, give the game's CPU time per real frame.
    #[test]
    fn framegen_cpu_busy_wait_per_real_frame_from_reflex_markers() {
        let now = Instant::now();
        let t_etw = now - ETW_LAG;
        let freq = 1_000_000i64;
        let now_qpc = 50_000_000i64;
        let mut f = EtwFrames::default();
        f.retarget(Some(42), now - Duration::from_secs(3));
        let mut ev = Vec::new();
        let real_us = 16_668i64;
        for i in 0..120i64 {
            let base = now_qpc - (120 - i) * real_us;
            let fid = i as u64 + 1;
            let push = |ev: &mut Vec<etw::Event>, tid, qpc, kind| {
                ev.push(etw::Event {
                    pid: 42,
                    tid,
                    qpc,
                    kind,
                });
            };
            push(
                &mut ev,
                10,
                base - 12_000,
                etw::Kind::SimStart {
                    frame_id: Some(fid),
                },
            );
            // The game's Present call: 0.4 ms inside it, the rest of the frame is CPU work.
            push(
                &mut ev,
                10,
                base,
                etw::Kind::AppPresentStart { frame_id: fid },
            );
            push(
                &mut ev,
                10,
                base + 400,
                etw::Kind::PresentEnd { frame_id: fid },
            );
            push(&mut ev, 10, base, etw::Kind::Multiplier(3));
            // Streamline presents 3 frames per real one on its own thread, 5.556 ms apart.
            for k in 0..3i64 {
                let q = base + k * 5_556;
                push(&mut ev, 20, q, etw::Kind::Present { swapchain: 9 });
                push(&mut ev, 20, q + 200, etw::Kind::PresentStop { ok: true });
            }
        }
        f.ingest(&mut ev, now_qpc, freq, now);

        let (dxgi_busy, _) = f.cpu_time(9, t_etw).expect("DXGI busy/wait");
        assert!(dxgi_busy < 6.0, "per presented frame: {dxgi_busy}");
        let fg = f
            .framegen(t_etw, now, 180.0)
            .expect("frame generation detected");
        assert_eq!(fg.multiplier, Some(3));
        let (busy, wait) = f.app_cpu_time(t_etw).expect("busy/wait per real frame");
        assert!((busy - 16.268).abs() < 0.05, "busy={busy}");
        assert!((wait - 0.4).abs() < 0.05, "wait={wait}");
    }

    /// Vulkan game with Reflex and frame generation off: no DXGI swap-chain events arrive, so
    /// `FrameTracker` falls back to Reflex `PRESENT_START`/`PRESENT_END` for CPU busy/wait.
    #[test]
    fn vulkan_reflex_without_framegen_falls_back_to_app_cpu_time() {
        let now = Instant::now();
        let t_etw = now - ETW_LAG;
        let freq = 1_000_000i64;
        let now_qpc = 50_000_000i64;
        let mut tracker = FrameTracker::new(Vec::new());
        tracker
            .frames
            .retarget(Some(42), now - Duration::from_secs(3));
        let mut ev = Vec::new();
        let frame_us = 16_667i64;
        for i in 0..80i64 {
            let base = now_qpc - (80 - i) * frame_us;
            let fid = i as u64 + 1;
            ev.push(etw::Event {
                pid: 42,
                tid: 10,
                qpc: base,
                kind: etw::Kind::AppPresentStart { frame_id: fid },
            });
            ev.push(etw::Event {
                pid: 42,
                tid: 10,
                qpc: base + 1_200,
                kind: etw::Kind::PresentEnd { frame_id: fid },
            });
        }
        tracker.frames.ingest(&mut ev, now_qpc, freq, now);
        assert!(tracker.frames.dominant(t_etw).is_none());
        assert!(tracker.frames.framegen(t_etw, now, 60.0).is_none());

        let g = shm::App {
            index: 0,
            pid: 42,
            name: "vk_game.exe".into(),
            api: 0x0000_0020, // Vulkan
            fps: 60.0,
            frametime_us: 16_667,
            age_ms: Some(0),
            res: Some((2560, 1440)),
            gpu: Some((0, 0)),
        };
        let out = tracker.build_game(&g, now);
        assert!(out.framegen.is_none());
        let (busy, wait) = out.cpu_time.expect("Reflex fallback busy/wait");
        assert!((busy - 15.467).abs() < 0.05, "busy={busy}");
        assert!((wait - 1.2).abs() < 0.05, "wait={wait}");
    }
}

#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    /// The definition, with a full sort: the mean frametime of the slowest 1% (0.1%) as FPS.
    fn reference(samples: &[u32]) -> Option<(f64, f64)> {
        let mut v: Vec<u32> = samples.iter().copied().filter(|&u| u > 0).collect();
        let n = v.len();
        if n < 100 {
            return None;
        }
        v.sort_unstable_by(|a, b| b.cmp(a));
        let fps = |s: &[u32]| {
            1e6 / (s.iter().map(|&u| u64::from(u)).sum::<u64>() as f64 / s.len() as f64)
        };
        Some((fps(&v[..(n / 100).max(1)]), fps(&v[..(n / 1000).max(1)])))
    }

    proptest! {
        /// The O(n) selection gives exactly the sorted definition, the 0.1% low is never above
        /// the 1% low, and both sit between the slowest and the fastest frame.
        #[test]
        fn lows_match_the_sorted_definition(
            samples in proptest::collection::vec(0u32..200_000, 0..3000),
        ) {
            let got = lows(samples.iter().copied());
            prop_assert_eq!(got, reference(&samples));
            if let Some((low1, low01)) = got {
                let real: Vec<u32> = samples.iter().copied().filter(|&u| u > 0).collect();
                let slowest = 1e6 / f64::from(*real.iter().max().expect("non-empty"));
                let fastest = 1e6 / f64::from(*real.iter().min().expect("non-empty"));
                prop_assert!(low01 <= low1);
                prop_assert!(low01 >= slowest * (1.0 - 1e-12));
                prop_assert!(low1 <= fastest * (1.0 + 1e-12));
            }
        }

        /// Reusing the buffer gives the same result as a fresh one.
        #[test]
        fn lows_reuse_the_buffer(
            a in proptest::collection::vec(1u32..100_000, 0..1500),
            b in proptest::collection::vec(1u32..100_000, 0..1500),
        ) {
            let mut buf = Vec::new();
            let _ = lows_into(&mut buf, a.iter().copied());
            prop_assert_eq!(lows_into(&mut buf, b.iter().copied()), lows(b.iter().copied()));
        }
    }
}
