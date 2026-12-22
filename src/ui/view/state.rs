//! Estado da interface: últimas coletas, histórico dos gráficos, extremos da sessão e seleção.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use ratatui::layout::Rect;

use super::events_tab::{AlertThresholds, EventFilter, EventLog};
use super::gpu::busiest_engine;
use super::gpu_detail::GpuDetailUi;
use super::gpu_tab::{self, GpuSort};
use super::options_modal::{OptionsSection, OptionsUi};
use super::proc_detail::{DetailCmd, DetailConns, DetailPath, ProcDetailUi};
use super::procs_tab::{self, ProcSort};
use super::table::{TableOps, TableState};
use crate::collect::proc_ctl::{AffinityInfo, Priority, ProcTarget, subtree_targets};
use crate::config::GraphWindow;
use crate::i18n::Lang;
use crate::model::{Disk, DiskTemp, Fast, Fps, Gpu, GpuProc, GpuSlow, Metric, Proc, Slow, View};
use crate::ui::glyphs::Symbols;
use crate::ui::widgets::Samples;

/// Preferences editable from the UI (Options menu and +/-) and persisted to `config.toml`.
/// The controller compares before and after each key or click (`derive_effects`) to emit runtime
/// effects and save.
#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    pub interval_ms: u64,
    pub theme: String,
    /// Storage Space member folding (`None` = auto).
    pub fold_pool: Option<bool>,
    pub show_game: bool,
    pub frametime_alert_ms: f64,
    pub net_bytes: bool,
    pub mouse: bool,
    pub start_maximized: bool,
    pub graph_symbols: Symbols,
    pub color_usage_pct: bool,
    pub language: Lang,
    pub check_updates: bool,
    pub debug: bool,
    pub proc_user_col: bool,
    pub proc_disk_col: bool,
    pub proc_conns_col: bool,
    pub proc_net_cols: bool,
    pub proc_path_col: bool,
    pub graph_window: GraphWindow,
    pub cpu_temp_alert_c: u32,
    pub gpu_temp_alert_c: u32,
    pub fps_drop_alert_pct: u32,
}

/// Leitura de temperatura/SMART da thread lenta, ligada ao disco da coleta rápida.
#[derive(Clone, Copy)]
pub struct DiskReading<'a> {
    pub temp: &'a DiskTemp,
    /// O disco com o mesmo número na coleta rápida (`None` sem a lista rápida).
    pub disk: Option<&'a Disk>,
    /// A leitura é deste disco. Falso = outro disco no mesmo número (trocado): espera a
    /// releitura em vez de mostrar a temperatura do anterior.
    pub current: bool,
}

/// A leitura de temperatura é deste disco: mesmo número e, quando os dois modelos são
/// conhecidos, mesmo modelo (um modelo que falhou de um lado não esconde a temperatura).
fn same_disk(t: &DiskTemp, d: &Disk) -> bool {
    t.number == d.number
        && match (&t.model, &d.model) {
            (Some(a), Ok(b)) => a == b,
            _ => true,
        }
}
/// Amostras guardadas por série (cobre ~500 colunas de braille).
pub(super) const HISTORY: usize = 1000;
/// Step of the coarse ring buffer used for long graph windows at short refresh intervals (5 s).
pub(super) const COARSE_STEP_MS: u64 = 5_000;
/// Number of coarse 5 s buckets per series (180 × 5 s = 15 min).
pub(super) const COARSE_HISTORY: usize = 180;
/// Intervalo de cada balde do histórico de longo prazo das temperaturas (5 s por ponto).
pub(super) const TEMP_STEP_MS: u64 = 5_000;
/// Quantidade máxima de baldes por sensor de temperatura (720 × 5 s = 1 hora).
pub(super) const TEMP_HISTORY: usize = 720;

/// Modo de exibição da aba Sensores (tecla `z` alterna, `Esc` volta ao padrão).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SensorsView {
    /// Tabela de sensores em cima + gráficos de temperaturas embaixo (quando há altura).
    #[default]
    Split,
    /// Gráficos de temperaturas ocupando toda a aba.
    GraphsOnly,
    /// Só a tabela de sensores (sem gráficos).
    TableOnly,
}

impl SensorsView {
    pub fn next(self) -> Self {
        match self {
            Self::Split => Self::GraphsOnly,
            Self::GraphsOnly => Self::TableOnly,
            Self::TableOnly => Self::Split,
        }
    }
}

/// Histórico de longo prazo de um sensor de temperatura em °C (5 s/balde, até 1 hora).
/// Guarda o máximo observado dentro de cada balde para preservar picos curtos.
#[derive(Clone, Default)]
pub(super) struct TempSeries(VecDeque<f32>);

impl TempSeries {
    fn push_bucket(&mut self, v: f64) {
        let v = if v.is_finite() { narrow(v) } else { f32::NAN };
        push_ring(&mut self.0, TEMP_HISTORY, v);
    }

    fn update_current(&mut self, v: f64) {
        if !v.is_finite() {
            return;
        }
        let v = narrow(v);
        match self.0.back_mut() {
            Some(last) if last.is_finite() => *last = last.max(v),
            Some(last) => *last = v,
            None => push_ring(&mut self.0, TEMP_HISTORY, v),
        }
    }

    pub(super) fn has_finite(&self) -> bool {
        self.0.iter().any(|v| v.is_finite())
    }

    /// Normaliza os valores em `20 °C..=limit` para `0..=1`, reduzindo por max-pooling quando há
    /// mais amostras do que `max_points` (ex.: `2 * largura` em braille) para caber toda a janela
    /// acumulada (até 1 h) sem perder picos.
    pub(super) fn sample_normalized(&self, limit: f64, max_points: usize) -> Vec<f32> {
        let n = self.0.len();
        if n == 0 || max_points == 0 {
            return Vec::new();
        }
        let span = (limit - 20.0).max(1.0);
        let norm = |t: f32| {
            if t.is_finite() {
                ((f64::from(t) - 20.0) / span).clamp(0.0, 1.0) as f32
            } else {
                f32::NAN
            }
        };
        if n <= max_points {
            return self.0.iter().copied().map(norm).collect();
        }
        let mut out = Vec::with_capacity(max_points);
        for i in 0..max_points {
            let start = i * n / max_points;
            let end = ((i + 1) * n / max_points).max(start + 1).min(n);
            let mut best = f32::NAN;
            for &v in self.0.range(start..end) {
                if v.is_finite() {
                    best = if best.is_finite() { best.max(v) } else { v };
                }
            }
            out.push(norm(best));
        }
        out
    }
}

/// Escopo de alteração de afinidade ou prioridade: só o processo selecionado ou toda a subárvore.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ApplyScope {
    #[default]
    Single,
    Tree,
}

/// Estado do balão de afinidade de CPU (grid interativo de processadores lógicos / threads).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AffinityUi {
    /// Processo selecionado (`[0]`) seguido de toda a sua subárvore de descendentes.
    pub targets: Vec<ProcTarget>,
    /// Se a alteração vai só para o processo selecionado ou para toda a subárvore.
    pub scope: ApplyScope,
    /// Máscara editada pelo usuário (bits 0..63).
    pub mask: u64,
    /// Máscara original lida do processo.
    pub initial_mask: u64,
    /// Máscara de threads disponíveis ao sistema neste grupo.
    pub system_mask: u64,
    /// Índices dos processadores lógicos disponíveis (em ordem crescente).
    pub cpus: Vec<u8>,
    /// Verdadeiro quando a CPU tem SMT (`logical == cores * 2`): habilita atalho de núcleos físicos (pares).
    pub has_smt: bool,
    /// Índice do cursor dentro de `cpus`.
    pub cursor: usize,
    /// Quantidade de colunas do grid no último desenho (para ↑/↓ pularem exatamente uma linha).
    pub cols: usize,
    /// Aviso dentro do balão (ex.: tentativa de aplicar sem nenhuma thread marcada).
    pub warn: Option<&'static str>,
}

impl AffinityUi {
    pub fn new(targets: Vec<ProcTarget>, info: AffinityInfo, has_smt: bool) -> Self {
        let cpus: Vec<u8> = (0..64u8)
            .filter(|&i| (info.system_mask & (1u64 << i)) != 0)
            .collect();
        let cols = default_grid_cols(cpus.len(), 8);
        Self {
            targets,
            scope: ApplyScope::Single,
            mask: info.process_mask & info.system_mask,
            initial_mask: info.process_mask & info.system_mask,
            system_mask: info.system_mask,
            cpus,
            has_smt,
            cursor: 0,
            cols,
            warn: None,
        }
    }

    pub fn root(&self) -> &ProcTarget {
        &self.targets[0]
    }

    pub fn active_targets(&self) -> &[ProcTarget] {
        match self.scope {
            ApplyScope::Single => &self.targets[..1],
            ApplyScope::Tree => &self.targets,
        }
    }

    pub fn selected_count(&self) -> u32 {
        (self.mask & self.system_mask).count_ones()
    }

    pub fn total_count(&self) -> u32 {
        self.cpus.len() as u32
    }

    pub fn is_selected(&self, idx: usize) -> bool {
        self.cpus
            .get(idx)
            .is_some_and(|&bit| (self.mask & (1u64 << bit)) != 0)
    }

    pub fn toggle_idx(&mut self, idx: usize) {
        if let Some(&bit) = self.cpus.get(idx) {
            self.cursor = idx;
            self.mask ^= 1u64 << bit;
            self.warn = None;
        }
    }

    pub fn toggle_current(&mut self) {
        self.toggle_idx(self.cursor);
    }

    pub fn select_all(&mut self) {
        self.mask = self.system_mask;
        self.warn = None;
    }

    pub fn clear_all(&mut self) {
        self.mask = 0;
        self.warn = None;
    }

    pub fn invert(&mut self) {
        self.mask = (!self.mask) & self.system_mask;
        self.warn = None;
    }

    pub fn select_even(&mut self) {
        const EVEN_BITS: u64 = 0x5555_5555_5555_5555;
        let even = EVEN_BITS & self.system_mask;
        if even != 0 {
            self.mask = even;
            self.warn = None;
        }
    }

    pub fn toggle_scope(&mut self) {
        if self.targets.len() > 1 {
            self.scope = match self.scope {
                ApplyScope::Single => ApplyScope::Tree,
                ApplyScope::Tree => ApplyScope::Single,
            };
        }
    }

    pub fn move_cursor(&mut self, dx: isize, dy: isize) {
        let len = self.cpus.len();
        if len == 0 {
            return;
        }
        let cols = self.cols.max(1);
        let row = (self.cursor / cols) as isize;
        let col = (self.cursor % cols) as isize;
        let rows = len.div_ceil(cols) as isize;
        let nr = (row + dy).clamp(0, rows - 1) as usize;
        let nc = (col + dx).clamp(0, cols as isize - 1) as usize;
        let next = (nr * cols + nc).min(len - 1);
        self.cursor = next;
    }
}

/// Número equilibrado de colunas para o grid de threads (até `max_cols`, no máximo 8).
pub(super) fn default_grid_cols(count: usize, max_cols: usize) -> usize {
    let cap = max_cols.clamp(1, 8);
    if count <= 4 {
        return count.max(1).min(cap);
    }
    if count <= 8 {
        return if cap >= 4 { 4 } else { cap };
    }
    if count == 12 && cap >= 6 {
        return 6;
    }
    cap
}

/// Estado do balão de prioridade do processo (ou da árvore).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PriorityUi {
    /// Processo selecionado (`[0]`) seguido de toda a sua subárvore de descendentes.
    pub targets: Vec<ProcTarget>,
    /// Se a alteração vai só para o processo selecionado ou para toda a subárvore.
    pub scope: ApplyScope,
    /// Prioridade atual lida do processo.
    pub current: Priority,
    /// Índice selecionado em `Priority::ALL`.
    pub selected: usize,
    /// Aguardando confirmação explícita `y` para aplicar `Realtime`.
    pub confirm_realtime: bool,
}

impl PriorityUi {
    pub fn new(targets: Vec<ProcTarget>, current: Priority) -> Self {
        let selected = Priority::ALL
            .iter()
            .position(|&p| p == current)
            .unwrap_or(3);
        Self {
            targets,
            scope: ApplyScope::Single,
            current,
            selected,
            confirm_realtime: false,
        }
    }

    pub fn root(&self) -> &ProcTarget {
        &self.targets[0]
    }

    pub fn active_targets(&self) -> &[ProcTarget] {
        match self.scope {
            ApplyScope::Single => &self.targets[..1],
            ApplyScope::Tree => &self.targets,
        }
    }

    pub fn chosen(&self) -> Priority {
        Priority::ALL[self.selected]
    }

    pub fn toggle_scope(&mut self) {
        if self.targets.len() > 1 {
            self.scope = match self.scope {
                ApplyScope::Single => ApplyScope::Tree,
                ApplyScope::Tree => ApplyScope::Single,
            };
        }
    }
}

/// Sobreposição ativa que captura o teclado (exclusivas por construção).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Modal {
    #[default]
    None,
    /// Digitando o filtro (tecla `/`): as teclas vão para o texto.
    Filter,
    /// Janela de ajuda aberta (tecla `?`; qualquer tecla fecha).
    Help { offset: usize, max: usize },
    /// Encerrar processo pedido (tecla Del na aba Processos), à espera da confirmação.
    ConfirmEnd { pid: u32, name: String, create: u64 },
    /// Balão de afinidade de CPU (tecla `a` na aba Processos).
    Affinity(AffinityUi),
    /// Balão de prioridade do processo (tecla `n` na aba Processos).
    Priority(PriorityUi),
    /// Interactive Options menu (`F2` or `[F2 Options]`).
    Options(OptionsUi),
    /// Pergunta de atualização (versão nova encontrada) ou atualização em andamento.
    Update(UpdateUi),
}

/// Rolagem da aba Sensores: deslocamento atual, se houve corte e quantas linhas ficaram
/// além da última coluna (para `PgDn`/`End` avançarem sem passar do fim).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SensorScroll {
    pub offset: usize,
    pub overflow: bool,
    pub beyond: usize,
}

impl SensorScroll {
    pub fn scroll_up(&mut self, n: usize) {
        self.offset = self.offset.saturating_sub(n);
    }

    pub fn scroll_down(&mut self, n: usize) {
        if self.overflow {
            let step = if self.beyond > 0 {
                n.min(self.beyond)
            } else {
                n
            };
            self.offset = self.offset.saturating_add(step);
        }
    }

    pub fn home(&mut self) {
        self.offset = 0;
    }

    pub fn end(&mut self) {
        self.offset = self.offset.saturating_add(self.beyond);
    }

    pub(super) fn clamp(&mut self, total_rows: usize) -> usize {
        self.offset = self.offset.min(total_rows.saturating_sub(1));
        self.offset
    }

    pub(super) fn record(&mut self, beyond: usize) {
        self.overflow = beyond > 0;
        self.beyond = beyond;
    }
}

/// Mensagem curta de resultado de uma ação (ex.: encerrar processo ou falha de atualização).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub text: String,
    pub err: bool,
    pub at: std::time::Instant,
}

/// Estado dos runtimes pedidos sob demanda para um processo na aba GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeStatus {
    /// Leitura em andamento em thread dedicada.
    Reading,
    /// Resultado pronto (lista de runtimes ou motivo).
    Ready(Metric<Vec<&'static str>>),
}

/// Aba visível.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Overview,
    Processes,
    Gpu,
    Sensors,
    Events,
}

/// Narrows a sample to the `f32` history: NaN stays a gap, a finite value beyond the `f32` range
/// clamps to `f32::MIN`/`f32::MAX` (never becomes infinite), and an infinity becomes `0.0` (as in
/// `Series::push`).
fn narrow(v: f64) -> f32 {
    if v.is_nan() {
        f32::NAN
    } else if v.is_finite() {
        v.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32
    } else {
        0.0
    }
}

/// `gaps` unstored leading gaps and both halves of a ring buffer as one zero-copy view.
fn ring(gaps: usize, d: &VecDeque<f32>) -> Samples<'_> {
    let (a, b) = d.as_slices();
    Samples::with_gaps(gaps, a, b)
}

/// Pushes to a bounded ring: O(1), never moves the stored samples.
fn push_ring(d: &mut VecDeque<f32>, cap: usize, v: f32) {
    if d.len() == cap {
        d.pop_front();
    }
    d.push_back(v);
}

/// Pushes to a bounded ring preceded by `gaps` unstored leading gaps: the oldest gap leaves
/// first when the whole is full.
fn push_after_gaps(gaps: &mut usize, d: &mut VecDeque<f32>, cap: usize, v: f32) {
    if *gaps > 0 && *gaps + d.len() >= cap {
        *gaps -= 1;
    }
    push_ring(d, cap, v);
}

/// Graph samples of a window: borrowed from the ring (`GraphWindow::Auto`, no allocation) or
/// resampled (fixed windows).
#[derive(Debug)]
pub(super) enum GraphPts<'a> {
    Borrowed(Samples<'a>),
    Owned(Vec<f32>),
}

impl GraphPts<'_> {
    pub(super) fn samples(&self) -> Samples<'_> {
        match self {
            Self::Borrowed(s) => *s,
            Self::Owned(v) => Samples::from(v.as_slice()),
        }
    }
}

impl<'a> From<&'a GraphPts<'_>> for Samples<'a> {
    fn from(p: &'a GraphPts<'_>) -> Self {
        p.samples()
    }
}

/// Série com tamanho limitado (anel rápido de `HISTORY` pontos + anel grosso de 5 s até 15 min).
/// Leading gaps (`NaN` before the first value) are counted, not stored: a series that never had
/// a value (a disconnected NIC, an engine slot the GPU lacks) holds no heap memory, and readers
/// see exactly the same samples (index-aligned, e.g. the real FPS under the FPS graph).
#[derive(Default)]
pub struct Series {
    raw: VecDeque<f32>,
    coarse: VecDeque<f32>,
    /// Leading gaps before `raw` (at most `HISTORY` in total with it).
    gaps: usize,
    /// Leading gap buckets before `coarse` (at most `COARSE_HISTORY` in total with it).
    coarse_gaps: usize,
}

impl Series {
    pub fn push(&mut self, v: f64) {
        // NaN = coleta sem valor: lacuna no gráfico (um 0 falso pareceria uso zero).
        let v = narrow(v);
        if self.raw.is_empty() && v.is_nan() {
            self.gaps = (self.gaps + 1).min(HISTORY);
        } else {
            push_after_gaps(&mut self.gaps, &mut self.raw, HISTORY, v);
        }
    }

    /// Pushes `v` to the fast ring and updates the 5 s max-pooled coarse ring (opening a new
    /// coarse bucket when `new_bucket` is true or the coarse ring is empty).
    pub(super) fn push_timed(&mut self, v: f64, new_bucket: bool) {
        self.push(v);
        let c = if v.is_finite() { narrow(v) } else { f32::NAN };
        if new_bucket || self.coarse.len() + self.coarse_gaps == 0 {
            if self.coarse.is_empty() && c.is_nan() {
                self.coarse_gaps = (self.coarse_gaps + 1).min(COARSE_HISTORY);
            } else {
                push_after_gaps(&mut self.coarse_gaps, &mut self.coarse, COARSE_HISTORY, c);
            }
        } else if c.is_finite() {
            if let Some(last) = self.coarse.back_mut() {
                *last = if last.is_finite() { last.max(c) } else { c };
            } else {
                // The current bucket is a counted gap: the value replaces it.
                self.coarse_gaps -= 1;
                self.coarse.push_back(c);
            }
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.raw.is_empty() && self.gaps == 0
    }

    pub(super) fn values(&self) -> Samples<'_> {
        ring(self.gaps, &self.raw)
    }

    /// Selects the ring buffer and total sample span for a fixed `window` (`1m`/`5m`/`15m`).
    fn source_for_window(&self, window: GraphWindow, interval_ms: u64) -> (Samples<'_>, usize) {
        let secs = window.secs().unwrap_or(60);
        let span_ms = secs * 1000;
        let step_ms = interval_ms.max(100);
        if (HISTORY as u64).saturating_mul(step_ms) >= span_ms {
            (self.values(), (span_ms / step_ms).max(1) as usize)
        } else {
            (
                ring(self.coarse_gaps, &self.coarse),
                (span_ms / COARSE_STEP_MS).max(1) as usize,
            )
        }
    }

    /// Samples for drawing a graph with `slots` sub-columns (`width * 2`).
    /// In `GraphWindow::Auto`, borrows `raw` with zero allocation; in fixed windows (`1m`/`5m`/`15m`),
    /// resamples right-aligned using max-pooling so short spikes are preserved.
    pub(super) fn window_samples(
        &self,
        window: GraphWindow,
        interval_ms: u64,
        slots: usize,
    ) -> GraphPts<'_> {
        if window == GraphWindow::Auto || slots == 0 {
            return GraphPts::Borrowed(self.values());
        }
        let mut out = Vec::new();
        if self.resample(window, interval_ms, slots, &mut out) {
            GraphPts::Owned(out)
        } else {
            GraphPts::Borrowed(Samples::default())
        }
    }

    /// `window_samples` into a caller-owned scratch buffer: a fixed window reuses its capacity
    /// across series (no allocation once grown); `Auto` borrows the ring.
    pub(super) fn window_samples_into<'a>(
        &'a self,
        window: GraphWindow,
        interval_ms: u64,
        slots: usize,
        scratch: &'a mut Vec<f32>,
    ) -> Samples<'a> {
        if window == GraphWindow::Auto || slots == 0 {
            return self.values();
        }
        if self.resample(window, interval_ms, slots, scratch) {
            Samples::from(scratch.as_slice())
        } else {
            Samples::default()
        }
    }

    /// Max-per-slot resampling of a fixed window into `out` (cleared first); false = no data.
    fn resample(
        &self,
        window: GraphWindow,
        interval_ms: u64,
        slots: usize,
        out: &mut Vec<f32>,
    ) -> bool {
        out.clear();
        let (src, win_len) = self.source_for_window(window, interval_ms);
        let tail = src.tail(win_len);
        if tail.is_empty() {
            return false;
        }
        let pad = win_len - tail.len();
        out.reserve(slots);
        for i in 0..slots {
            let start = i * win_len / slots;
            let end = ((i + 1) * win_len / slots).max(start + 1).min(win_len);
            let s = start.max(pad);
            let e = end.max(pad);
            if s >= e {
                out.push(f32::NAN);
                continue;
            }
            let mut best = f32::NAN;
            for v in ((s - pad)..(e - pad)).filter_map(|k| tail.get(k)) {
                if v.is_finite() {
                    best = if best.is_finite() { best.max(v) } else { v };
                }
            }
            out.push(best);
        }
        true
    }

    /// Maior valor entre as últimas `n` amostras.
    pub(super) fn max_of(&self, n: usize) -> f64 {
        max_finite(self.values().tail(n))
    }

    /// Maximum finite value in the visible graph window.
    pub(super) fn window_max(
        &self,
        window: GraphWindow,
        interval_ms: u64,
        auto_samples: usize,
    ) -> f64 {
        if window == GraphWindow::Auto {
            return self.max_of(auto_samples);
        }
        let (src, win_len) = self.source_for_window(window, interval_ms);
        max_finite(src.tail(win_len))
    }

    /// Há ao menos um ponto finito na série inteira (falso quando só sobraram lacunas `NaN`).
    pub(super) fn has_finite(&self) -> bool {
        self.raw.iter().any(|v| v.is_finite()) || self.coarse.iter().any(|v| v.is_finite())
    }

    /// Há ao menos um ponto finito nas últimas `n` amostras (janela visível do gráfico).
    pub(super) fn has_finite_in(&self, n: usize) -> bool {
        self.values().tail(n).iter().any(f32::is_finite)
    }

    /// Whether there is at least one finite sample in the visible graph window.
    pub(super) fn has_finite_in_window(
        &self,
        window: GraphWindow,
        interval_ms: u64,
        auto_samples: usize,
    ) -> bool {
        if window == GraphWindow::Auto {
            return self.has_finite_in(auto_samples);
        }
        let (src, win_len) = self.source_for_window(window, interval_ms);
        src.tail(win_len).iter().any(f32::is_finite)
    }
}

/// Largest sample, at least 0 (gaps ignored).
fn max_finite(s: Samples<'_>) -> f64 {
    f64::from(s.iter().fold(0.0_f32, f32::max))
}

/// Mínimo e máximo da sessão (zerados com `r`).
#[derive(Clone, Copy, Default)]
pub struct MinMax(Option<(f64, f64)>);

impl MinMax {
    fn update(&mut self, v: f64) {
        if !v.is_finite() {
            return;
        }
        self.0 = Some(match self.0 {
            None => (v, v),
            Some((lo, hi)) => (lo.min(v), hi.max(v)),
        });
    }

    pub(super) fn get(self) -> Option<(f64, f64)> {
        self.0
    }
}

/// Extremos da sessão de cada série exibida.
#[derive(Default)]
pub(super) struct Session {
    pub(super) cpu: MinMax,
    pub(super) tctl: MinMax,
    pub(super) cpu_power: MinMax,
    pub(super) gpu: MinMax,
    pub(super) gpu_temp: MinMax,
    pub(super) gpu_power: MinMax,
    pub(super) vram: MinMax,
    pub(super) gfx_clock: MinMax,
    pub(super) ram: MinMax,
    pub(super) commit: MinMax,
    pub(super) send: HashMap<String, MinMax>,
    pub(super) recv: HashMap<String, MinMax>,
    pub(super) fps: MinMax,
    pub(super) ft: MinMax,
    /// Aba Sensores: extremos de cada sensor numérico, pela chave "grupo/nome".
    pub(super) sensors: HashMap<super::sensors_tab::SensorId, MinMax>,
    /// Aba Sensores: histórico de longo prazo (5 s/ponto, até 1 h) de cada temperatura.
    pub(super) temps: HashMap<super::sensors_tab::SensorId, TempSeries>,
    /// Tempo acumulado no balde atual de temperatura (ms) e quantidade de baldes registrados.
    pub(super) temp_bucket_ms: u64,
    pub(super) temp_buckets: usize,
}

/// Estado da interface: os últimos dados, o histórico dos gráficos e os extremos da sessão.
#[derive(Default)]
pub struct State {
    pub fast: Option<Arc<Fast>>,
    pub slow: Option<Arc<Slow>>,
    pub fps: Option<Arc<Fps>>,
    pub interval_ms: u64,
    pub tab: Tab,
    /// Membros do Storage Space recolhidos: `None` = automático (recolhe se não couberem).
    pub fold_pool: Option<bool>,
    /// Relógio da barra de abas (vem de fora: o desenho é puro).
    pub clock: String,
    pub(super) cpu: Series,
    pub(super) cores: Vec<Series>,
    /// Tempo de kernel (total e por lógico), alinhado com `cpu` e `cores`.
    pub(super) cpu_kernel: Series,
    pub(super) cores_kernel: Vec<Series>,
    /// Histórico de cada GPU (todas, para a troca não começar vazia).
    pub(super) gpu: Vec<Series>,
    /// Encoder, decoder, atividade da memória, uso geral e a outra engine de cada GPU (grade
    /// ao lado do gráfico).
    /// Séries das engines por GPU: `[encoder/codec, decoder, memória, uso 3D, outra 1, outra 2]`.
    pub(super) gpu_video: Vec<[Series; 6]>,
    pub(super) disks: HashMap<u32, Series>,
    pub(super) send: HashMap<String, Series>,
    pub(super) recv: HashMap<String, Series>,
    pub(super) game_fps: Series,
    /// FPS real com frame gen (NaN sem frame gen), alinhado com `game_fps`.
    pub(super) game_real: Series,
    pub(super) game_ft: Series,
    /// FPS mais recente e o pior frametime (ms) desde o último tick da UI.
    pending_fps: Option<f64>,
    pending_ft: Option<f64>,
    /// Elapsed ms in the current 5 s coarse graph bucket (shared across Overview series).
    coarse_bucket_ms: u64,
    coarse_started: bool,
    pub(super) session: Session,
    /// Aba Processos: a última lista (só chega com a aba visível), cursor, ordem e filtro.
    /// Shared with the slow collection (`Arc`): a new list costs no copy.
    pub procs: Option<Arc<Metric<Vec<Proc>>>>,
    pub proc_table: TableState<ProcSort>,
    /// Rows of the last drawn Processes table (reused while nothing they depend on changed).
    pub(super) proc_rows_cache: procs_tab::RowCache,
    /// Árvore de processos (tecla `e`), sem filtro.
    pub proc_tree: bool,
    /// Docked bottom Process Detail drawer (`Enter` on Processes tab); focus stays pinned on this
    /// process until closed (`Enter`, `Esc`, `[× close]`, or switching tabs).
    pub proc_detail: Option<Box<ProcDetailUi>>,
    /// Áreas clicáveis do último desenho (mouse).
    pub hits: Hits,
    /// Caixa da aba Geral ampliada para a aba inteira (tecla `z`).
    zoom: Option<Zoom>,
    /// Esconder a caixa de jogo (FPS e frametime) na aba Geral (tecla `f`).
    hide_game: bool,
    /// Aba Sensores: deslocamento e estado de rolagem do último desenho.
    pub sensors: SensorScroll,
    /// Aba Sensores: divisão tabela+gráficos, só gráficos ou só tabela (tecla `z`).
    pub sensors_view: SensorsView,
    /// Events tab (`5 Events`): session event log, category filter, and scroll state.
    pub events: EventLog,
    pub(super) events_lines: super::events_tab::LinesCache,
    pub events_filter: EventFilter,
    pub events_scroll: SensorScroll,
    pub filter: String,
    /// Aba GPU: processos da GPU exibida, cursor, ordem e runtimes pedidos (Enter), por PID.
    pub gpu_procs: Option<Arc<Metric<Vec<GpuProc>>>>,
    pub gpu_table: TableState<GpuSort>,
    /// Docked bottom GPU Process Detail drawer (`Enter` on GPU tab); focus stays pinned on this
    /// process until closed (`Enter`, `Esc`, `[× close]`, or switching tabs).
    pub gpu_detail: Option<Box<GpuDetailUi>>,
    /// GPU exibida nas abas Geral e GPU (tecla `g`; posição na lista, 1ª se sumir).
    pub gpu_sel: usize,
    /// Tela congelada (tecla `p` ou Espaço): as coletas continuam, mas não entram na tela.
    pub paused: bool,
    /// The window is minimized: nothing is drawn.
    pub minimized: bool,
    /// Sobreposição ativa que captura o teclado (filtro, ajuda, confirmação ou atualização).
    pub modal: Modal,
    /// Mensagem curta de uma ação (fim de processo).
    pub toast: Option<Toast>,
    /// Do config (valem na hora quando o arquivo muda ou pelo menu de opções).
    pub frametime_alert_ms: f64,
    pub net_bytes: bool,
    pub mouse: bool,
    pub start_maximized: bool,
    pub graph_symbols: Symbols,
    pub color_usage_pct: bool,
    pub language: Lang,
    pub check_updates: bool,
    pub debug: bool,
    pub proc_user_col: bool,
    pub proc_disk_col: bool,
    pub proc_conns_col: bool,
    pub proc_net_cols: bool,
    pub proc_path_col: bool,
    pub graph_window: GraphWindow,
    pub cpu_temp_alert_c: u32,
    pub gpu_temp_alert_c: u32,
    pub fps_drop_alert_pct: u32,
    /// Taxa de atualização do monitor principal (teto do gráfico de FPS); vem de fora.
    pub refresh_hz: Option<u32>,
    /// Tema atual (menu de opções, gravado no config).
    pub theme_name: String,
    /// Aviso da configuração (arquivo com erro, gravação recusada), no rodapé.
    pub notice: Option<String>,
    /// Por PID, com o nome do processo lido (PID reaproveitado por outro não herda o resultado).
    pub runtimes: HashMap<u32, (String, RuntimeStatus)>,
    /// Latched Overview `top_h` keyed by geometry/disk/GPU state so transient VRAM/shared legend
    /// or throttle wraps never jump the top/bottom split or resize the `game` box when a game
    /// opens or exits.
    pub(super) overview_top_h: Option<(OverviewTopKey, u16)>,
}

/// Cache key for the latched Overview `top_h` split:
/// `(body_w, body_h, hide_game, disk_rows, gpu_sel, has_slow_vram)`.
pub(super) type OverviewTopKey = (u16, u16, bool, u16, usize, bool);

impl State {
    pub fn new(interval_ms: u64) -> Self {
        Self {
            interval_ms,
            frametime_alert_ms: crate::config::DEFAULT_FRAMETIME_ALERT_MS,
            mouse: true,
            start_maximized: true,
            color_usage_pct: true,
            check_updates: true,
            proc_user_col: true,
            proc_disk_col: true,
            proc_net_cols: true,
            proc_path_col: true,
            cpu_temp_alert_c: crate::config::DEFAULT_CPU_TEMP_ALERT_C,
            gpu_temp_alert_c: crate::config::DEFAULT_GPU_TEMP_ALERT_C,
            fps_drop_alert_pct: crate::config::DEFAULT_FPS_DROP_ALERT_PCT,
            ..Default::default()
        }
    }

    /// Digitando o filtro (`/`): o teclado vai para o texto do filtro.
    pub fn is_filtering(&self) -> bool {
        matches!(self.modal, Modal::Filter)
    }

    /// Exibe a mensagem curta (`toast`) na tela até `TOAST_FOR`.
    pub fn show_toast(&mut self, text: impl Into<String>, err: bool, at: std::time::Instant) {
        self.toast = Some(Toast {
            text: text.into(),
            err,
            at,
        });
    }

    /// Expira a mensagem curta (`toast`) depois de `TOAST_FOR`; devolve `true` se ela sumiu
    /// (pede redesenho mesmo com a tela pausada).
    pub fn expire_toast(&mut self, now: std::time::Instant) -> bool {
        if let Some(t) = &self.toast
            && now.saturating_duration_since(t.at) >= TOAST_FOR
        {
            self.toast = None;
            return true;
        }
        false
    }

    /// Mínimo e máximo da sessão de um sensor numérico (aba Sensores).
    pub(in crate::ui) fn session_sensor(
        &self,
        id: super::sensors_tab::SensorId,
    ) -> Option<(f64, f64)> {
        self.session.sensors.get(&id).copied().and_then(MinMax::get)
    }

    /// Histórico de longo prazo de um sensor de temperatura (aba Sensores).
    pub(super) fn temp_series(&self, id: super::sensors_tab::SensorId) -> Option<&TempSeries> {
        self.session.temps.get(&id)
    }

    /// Janela de tempo acumulada nos gráficos de temperatura, em segundos.
    pub(super) fn temp_span_secs(&self) -> u64 {
        self.session.temp_buckets as u64 * (TEMP_STEP_MS / 1000)
    }

    /// Tecla `z` na aba Sensores: cicla entre dividido, só gráficos e só tabela.
    pub fn cycle_sensors_view(&mut self) {
        self.sensors_view = self.sensors_view.next();
        self.sensors = SensorScroll::default();
    }

    pub fn zoom(&self) -> Option<Zoom> {
        self.zoom
    }

    pub fn set_zoom(&mut self, z: Option<Zoom>) {
        self.zoom = if self.hide_game && z == Some(Zoom::Game) {
            None
        } else {
            z
        };
    }

    pub fn cycle_zoom(&mut self) {
        self.zoom = Zoom::next(self.zoom, self.hide_game);
    }

    pub fn hide_game(&self) -> bool {
        self.hide_game
    }

    pub(super) fn active_table_mut(&mut self) -> Option<&mut dyn TableOps> {
        match self.tab {
            Tab::Processes => Some(&mut self.proc_table),
            Tab::Gpu => Some(&mut self.gpu_table),
            Tab::Overview | Tab::Sensors | Tab::Events => None,
        }
    }

    /// Tecla `f`: esconde ou mostra a caixa de jogo (FPS e frametime) na aba Geral.
    pub fn toggle_game(&mut self) {
        self.set_hide_game(!self.hide_game);
    }

    /// Sem a caixa de jogo, o zoom não fica nela (a única regra das preferências).
    fn set_hide_game(&mut self, hide: bool) {
        self.hide_game = hide;
        if hide && self.zoom == Some(Zoom::Game) {
            self.zoom = None;
        }
    }

    /// Current preferences editable in the UI and saved to `config.toml`.
    pub fn prefs(&self) -> Prefs {
        Prefs {
            interval_ms: self.interval_ms,
            theme: self.theme_name.clone(),
            fold_pool: self.fold_pool,
            show_game: !self.hide_game,
            frametime_alert_ms: self.frametime_alert_ms,
            net_bytes: self.net_bytes,
            mouse: self.mouse,
            start_maximized: self.start_maximized,
            graph_symbols: self.graph_symbols,
            color_usage_pct: self.color_usage_pct,
            language: self.language,
            check_updates: self.check_updates,
            debug: self.debug,
            proc_user_col: self.proc_user_col,
            proc_disk_col: self.proc_disk_col,
            proc_conns_col: self.proc_conns_col,
            proc_net_cols: self.proc_net_cols,
            proc_path_col: self.proc_path_col,
            graph_window: self.graph_window,
            cpu_temp_alert_c: self.cpu_temp_alert_c,
            gpu_temp_alert_c: self.gpu_temp_alert_c,
            fps_drop_alert_pct: self.fps_drop_alert_pct,
        }
    }

    /// Applies preferences (startup and live `config.toml` reload).
    pub fn set_prefs(&mut self, p: Prefs) {
        self.interval_ms = p.interval_ms;
        self.theme_name = p.theme;
        self.fold_pool = p.fold_pool;
        self.set_hide_game(!p.show_game);
        self.frametime_alert_ms = p.frametime_alert_ms;
        self.net_bytes = p.net_bytes;
        self.mouse = p.mouse;
        self.start_maximized = p.start_maximized;
        self.graph_symbols = p.graph_symbols;
        self.color_usage_pct = p.color_usage_pct;
        self.language = p.language;
        self.check_updates = p.check_updates;
        self.debug = p.debug;
        self.proc_user_col = p.proc_user_col;
        self.proc_disk_col = p.proc_disk_col;
        self.proc_conns_col = p.proc_conns_col;
        self.proc_net_cols = p.proc_net_cols;
        self.proc_path_col = p.proc_path_col;
        self.graph_window = p.graph_window;
        self.cpu_temp_alert_c = p.cpu_temp_alert_c;
        self.gpu_temp_alert_c = p.gpu_temp_alert_c;
        self.fps_drop_alert_pct = p.fps_drop_alert_pct;
    }

    /// Clears recorded session events on the Events tab (`c`).
    pub fn clear_events(&mut self) {
        self.events.clear();
        self.events_scroll = SensorScroll::default();
    }

    /// Cycles the Overview graph time window (`auto` → `1 min` → `5 min` → `15 min`).
    pub fn cycle_graph_window(&mut self) {
        self.graph_window = self.graph_window.next();
    }

    /// Posição da GPU exibida numa lista de `n` GPUs (a 1ª se a escolhida sumiu).
    pub fn gpu_index(&self, n: usize) -> usize {
        if self.gpu_sel < n { self.gpu_sel } else { 0 }
    }

    /// Quantas GPUs a última coleta trouxe.
    pub fn gpu_count(&self) -> usize {
        self.fast
            .as_ref()
            .and_then(|f| f.gpus.as_ref().ok())
            .map_or(0, Vec::len)
    }

    /// Tecla `g`: próxima GPU. Os extremos da sessão da GPU passam a ser os da nova (zerados);
    /// a lista da aba GPU espera a coleta seguinte, como na troca de aba.
    pub fn next_gpu(&mut self) {
        let n = self.gpu_count();
        if n < 2 {
            return;
        }
        self.select_gpu((self.gpu_index(n) + 1) % n);
    }

    /// Troca a GPU exibida (tecla `g`, ou a selecionada sumiu): extremos zerados, e a lista da
    /// aba GPU vem da última coleta lenta, que já trouxe todas as GPUs (ou a falha).
    fn select_gpu(&mut self, sel: usize) {
        self.gpu_sel = sel;
        self.reset_gpu_session();
        self.gpu_procs = None;
        if self.tab == Tab::Gpu {
            match self.slow.as_ref().map(|s| &s.gpus) {
                Some(Ok(list)) => {
                    self.gpu_procs = self.slow_gpu(list).and_then(|g| g.procs.clone());
                }
                Some(Err(e)) => self.gpu_procs = Some(Arc::new(Err(e.clone()))),
                None => {}
            }
        }
        self.gpu_table.cursor = super::table::Cursor::default();
        self.gpu_detail = None;
        self.hits.gpu_detail = None;
        self.runtimes.clear();
    }

    /// `index` da GPU exibida: a da posição escolhida na lista rápida (que dá o título).
    fn shown_gpu_index(&self) -> Option<u32> {
        let list = self.fast.as_ref()?.gpus.as_ref().ok()?;
        list.get(self.gpu_index(list.len())).map(|g| g.index)
    }

    /// A GPU exibida na lista lenta. As threads refazem a lista cada uma no seu tempo (GPU que
    /// apareceu ou sumiu), então a junção é sempre pelo `index`, a mesma regra de [`Self::slow_of`]:
    /// sem a GPU na lenta, `None` (aguarda) em vez dos dados de outra. Sem a lista rápida, pela
    /// posição na própria lenta.
    pub fn slow_gpu<'a>(&self, list: &'a [GpuSlow]) -> Option<&'a GpuSlow> {
        match self.shown_gpu_index() {
            Some(i) => list.iter().find(|g| g.index == i),
            None => list.get(self.gpu_index(list.len())),
        }
    }

    /// A coleta lenta (PCIe, VRAM por categoria, processos) de uma GPU da lista rápida.
    pub fn slow_of(&self, g: &Gpu) -> Option<&GpuSlow> {
        self.slow
            .as_ref()?
            .gpus
            .as_ref()
            .ok()?
            .iter()
            .find(|x| x.index == g.index)
    }

    /// Leituras da thread lenta (temperatura e SMART) dos discos que a coleta rápida mostra:
    /// um disco removido (USB) não aparece. Sem a lista rápida, todas. A única regra de junção
    /// entre as duas listas de discos.
    pub fn disk_readings(&self) -> impl Iterator<Item = DiskReading<'_>> {
        let fast = self.fast.as_ref().map(|f| f.disks.as_ref());
        let temps = match self.slow.as_ref().map(|s| &s.disk_temps) {
            Some(Ok(l)) => l.as_slice(),
            _ => &[],
        };
        temps.iter().filter_map(move |t| {
            let disk = match fast {
                Some(Ok(list)) => Some(list.iter().find(|d| d.number == t.number)?),
                _ => None,
            };
            Some(DiskReading {
                temp: t,
                disk,
                current: disk.is_none_or(|d| same_disk(t, d)),
            })
        })
    }

    /// A leitura da thread lenta do disco `d` (mesmo número; `current` diz se é do mesmo modelo).
    pub fn reading_of(&self, d: &Disk) -> Option<DiskReading<'_>> {
        self.disk_readings().find(|r| r.temp.number == d.number)
    }

    /// Extremos da sessão da GPU exibida (zerados ao trocar de GPU).
    fn reset_gpu_session(&mut self) {
        for m in [
            &mut self.session.gpu,
            &mut self.session.gpu_temp,
            &mut self.session.gpu_power,
            &mut self.session.vram,
            &mut self.session.gfx_clock,
        ] {
            *m = MinMax::default();
        }
    }

    /// What the slow thread must collect for the screen: the lists of the tab in view. Nothing
    /// while they cannot change on it: paused, or minimized without a detail panel (whose
    /// graphs keep their history).
    pub fn view(&self) -> View {
        let detail = self.proc_detail.is_some() || self.gpu_detail.is_some();
        if self.paused || (self.minimized && !detail) {
            return View::default();
        }
        View {
            procs: self.tab == Tab::Processes,
            gpu: self.tab == Tab::Gpu,
            conns: self.tab == Tab::Processes && self.proc_conns_col,
            net: self.tab == Tab::Processes && self.proc_net_cols,
            full_procs: self.tab == Tab::Processes
                || (self.tab == Tab::Gpu && (self.proc_path_col || self.gpu_detail.is_some())),
        }
    }

    /// Troca de aba: a lista da aba que sai é descartada (ao voltar, espera dado novo em vez
    /// de mostrar um retrato velho) e as áreas de clique de lista são limpas.
    pub fn set_tab(&mut self, t: Tab) {
        if t != self.tab {
            self.tab = t;
            self.procs = None;
            self.gpu_procs = None;
            self.proc_detail = None;
            self.gpu_detail = None;
            self.hits.list = None;
            self.hits.proc_detail = None;
            self.hits.gpu_detail = None;
            if matches!(self.modal, Modal::Filter) {
                self.modal = Modal::None;
            }
            // A última coleta lenta já trouxe a falha das abas (a thread parou): ela aparece
            // em vez de "waiting" (dado novo, se vier, substitui).
            // Só nas abas que mostram a lista: na Geral nada a limparia (a coleta para) e a
            // falha ficaria presa no rodapé.
            // A lista da GPU herda a falha da coleta da GPU (não a dos processos).
            if matches!(t, Tab::Processes | Tab::Gpu)
                && let Some(Some(p)) = self.slow.as_ref().map(|s| &s.procs)
                && p.is_err()
            {
                self.procs = Some(Arc::clone(p));
            }
            if t == Tab::Gpu
                && let Some(Err(e)) = self.slow.as_ref().map(|s| &s.gpus)
            {
                self.gpu_procs = Some(Arc::new(Err(e.clone())));
            }
        }
    }

    /// Nova coleta da thread lenta.
    pub fn push_slow(&mut self, s: impl Into<Arc<Slow>>) {
        let s = s.into();
        if let Some(p) = &s.procs
            && self.tab == Tab::Processes
        {
            if let Ok(list) = &**p
                && let Some(ui) = &mut self.proc_detail
            {
                ui.update_from(list, Some(crate::win::now_filetime()));
            }
            self.procs = Some(Arc::clone(p));
        }
        if self.tab == Tab::Gpu {
            if let Some(p) = &s.procs {
                self.procs = Some(Arc::clone(p));
            }
            match &s.gpus {
                Ok(list) => {
                    if let Some(g) = self.slow_gpu(list) {
                        if let Some(p) = &g.procs {
                            self.gpu_procs = Some(Arc::clone(p));
                        }
                    } else {
                        // A GPU exibida não está na lista lenta (sumiu, ou a lenta ainda não a
                        // achou): a lista dela não vale mais.
                        self.gpu_procs = None;
                        self.runtimes.clear();
                    }
                }
                Err(e) => self.gpu_procs = Some(Arc::new(Err(e.clone()))),
            }
            // Runtimes de processos que saíram da lista não valem mais.
            if let Some(Ok(list)) = self.gpu_procs.as_deref() {
                self.runtimes
                    .retain(|pid, (name, _)| list.iter().any(|p| p.pid == *pid && &p.name == name));
            }
            if let Some(ui) = &self.gpu_detail {
                let target_pid = ui.target.pid;
                let target_name = ui.target.name.clone();
                let category = self.gpu_proc_category_from(
                    target_pid,
                    &target_name,
                    s.gpus
                        .as_ref()
                        .ok()
                        .and_then(|l| self.slow_gpu(l))
                        .and_then(|g| g.vram.as_ref().ok()),
                );
                let vram_total = self.active_gpu_vram_total();
                let procs_slice = self
                    .procs
                    .as_deref()
                    .and_then(|m| m.as_ref().ok())
                    .map(Vec::as_slice);
                if let Some(Ok(list)) = self.gpu_procs.as_deref()
                    && let Some(ui) = &mut self.gpu_detail
                {
                    ui.update_from(list, procs_slice, Some(category), vram_total);
                }
            }
        }
        let disks = self
            .fast
            .as_ref()
            .and_then(|f| f.disks.as_ref().ok())
            .map(Vec::as_slice);
        self.events.update_slow(&self.clock, &s, disks);
        self.slow = Some(s);
        self.update_sensors(0);
    }

    /// PIDs que a leitura de módulos nunca abre: o jogo e os apps com o hook do RTSS.
    /// `None`: o RTSS ainda não deu a lista (início, RTSS fechado ou reconectando): sem ela não
    /// dá para saber qual processo é jogo, então nenhum é aberto.
    pub fn protected_pids(&self) -> Option<Vec<u32>> {
        let f = self.fps.as_ref()?;
        f.rtss.as_ref().ok()?;
        let mut v = f.hooked.clone();
        if let Ok(g) = &f.game {
            v.push(g.pid);
        }
        Some(v)
    }

    /// `true` quando a GPU atualmente selecionada expõe vídeo unificado (ex.: AMD VCN).
    pub(super) fn active_gpu_unified_video(&self) -> bool {
        let Some(Ok(list)) = self.fast.as_ref().map(|f| &f.gpus) else {
            return false;
        };
        list.get(self.gpu_index(list.len()))
            .is_some_and(|g| g.unified_video)
    }

    /// Selected GPU process on the GPU tab (applying any pending cursor moves).
    pub(super) fn selected_gpu_proc(&mut self) -> Option<GpuProc> {
        let Some(Ok(list)) = self.gpu_procs.as_deref() else {
            return None;
        };
        let unified_video = self.active_gpu_unified_video();
        let rows = gpu_tab::sorted_gpu_with(
            list,
            self.gpu_table.sort,
            self.gpu_table.reverse,
            &self.filter,
            unified_video,
        );
        let page = self.gpu_table.cursor.page();
        let (Some(i), _) = self
            .gpu_table
            .cursor
            .resolve(rows.len(), |i| rows[i].pid, page)
        else {
            return None;
        };
        Some(rows[i].clone())
    }

    /// VRAM category label (`game`, `browser`, `compositor`, `system`, `kernel`, `app`) for a GPU
    /// process, matching the legend on Overview and GPU tabs.
    fn gpu_proc_category_from(
        &self,
        pid: u32,
        name: &str,
        vram: Option<&crate::model::VramBreakdown>,
    ) -> &'static str {
        if super::table::game_pid(self) == Some(pid) {
            return "game";
        }
        if let Some(b) = vram
            && let Some(vp) = b.processes.iter().find(|p| p.pid == pid)
        {
            return vp.kind.label();
        }
        if name.eq_ignore_ascii_case("dwm.exe") {
            "compositor"
        } else if pid <= 4 {
            "system"
        } else {
            "app"
        }
    }

    /// VRAM category label for a GPU process from the currently selected GPU's breakdown.
    pub(super) fn gpu_proc_category(&self, pid: u32, name: &str) -> &'static str {
        let vram = self
            .slow
            .as_ref()
            .and_then(|s| s.gpus.as_ref().ok())
            .and_then(|l| self.slow_gpu(l))
            .and_then(|g| g.vram.as_ref().ok());
        self.gpu_proc_category_from(pid, name, vram)
    }

    /// Total dedicated VRAM (bytes) of the currently selected GPU, when known.
    pub(super) fn active_gpu_vram_total(&self) -> Option<u64> {
        let g = self
            .fast
            .as_ref()
            .and_then(|f| f.gpus.as_ref().ok())
            .and_then(|l| l.get(self.gpu_index(l.len())));
        if let Some(Ok((_, total))) = g.map(|g| &g.dedicated)
            && *total > 0
        {
            return Some(*total);
        }
        self.slow
            .as_ref()
            .and_then(|s| s.gpus.as_ref().ok())
            .and_then(|l| self.slow_gpu(l))
            .and_then(|g| g.vram.as_ref().ok())
            .map(|b| b.total)
            .filter(|&t| t > 0)
    }

    /// Matching `Proc` entry for a PID from the latest process snapshot (for user, CPU%, RAM).
    pub(super) fn proc_by_pid(&self, pid: u32) -> Option<Proc> {
        match self.procs.as_deref() {
            Some(Ok(list)) => list.iter().find(|p| p.pid == pid).cloned(),
            _ => None,
        }
    }

    /// Requests an on-demand GPU runtime inspection for a specific process (`r` inside the GPU
    /// detail drawer), preserving the ADR 0004 anticheat guard.
    pub fn request_runtimes_for(
        &mut self,
        pid: u32,
        name: String,
        create: Option<u64>,
    ) -> Option<RuntimeJob> {
        if self
            .runtimes
            .get(&pid)
            .is_some_and(|(n, r)| *n == name && matches!(r, RuntimeStatus::Reading))
        {
            return None;
        }
        let create = create.filter(|&c| c > 0).or_else(|| {
            self.procs
                .as_deref()
                .and_then(|m| m.as_ref().ok())
                .and_then(|l| l.iter().find(|p| p.pid == pid).map(|p| p.create))
        });
        let Some(protected) = self.protected_pids() else {
            self.runtimes.insert(
                pid,
                (
                    name,
                    RuntimeStatus::Ready(crate::model::neutral(
                        "skipped: waiting for RTSS to list the hooked apps (anticheat safety)",
                    )),
                ),
            );
            return None;
        };
        self.runtimes
            .insert(pid, (name.clone(), RuntimeStatus::Reading));
        Some(RuntimeJob {
            pid,
            name,
            create,
            protected,
        })
    }

    /// Pedido de leitura dos runtimes do processo selecionado na aba GPU (aplicando antes as
    /// teclas de seleção ainda pendentes, sobre a lista exibida).
    #[cfg(test)]
    pub fn request_runtimes(&mut self) -> Option<RuntimeJob> {
        let p = self.selected_gpu_proc()?;
        self.request_runtimes_for(p.pid, p.name, None)
    }

    /// Resultado de uma leitura de runtimes (vale se o processo da linha ainda é o mesmo).
    pub fn finish_runtimes(&mut self, pid: u32, name: String, r: Metric<Vec<&'static str>>) {
        if self.runtimes.get(&pid).is_some_and(|(n, _)| *n == name) {
            self.runtimes.insert(pid, (name, RuntimeStatus::Ready(r)));
        }
    }

    /// Finishes the async kernel path + local start-time lookup for an open Process or GPU Detail
    /// drawer.
    pub fn finish_proc_path(
        &mut self,
        target: &ProcTarget,
        path: Result<String, String>,
        started_at: Option<String>,
        elapsed_secs: Option<u64>,
    ) {
        if let Some(ui) = &mut self.proc_detail
            && ui.target == *target
        {
            ui.path = DetailPath::Ready(path.clone());
            if started_at.is_some() {
                ui.started_at = started_at;
            }
            if elapsed_secs.is_some() {
                ui.elapsed_secs = elapsed_secs;
            }
        }
        if let Some(ui) = &mut self.gpu_detail
            && ui.target.pid == target.pid
            && ui.target.name == target.name
        {
            ui.path = DetailPath::Ready(path);
        }
    }

    /// Finishes the on-demand command line read for an open Process Detail drawer.
    pub fn finish_proc_command(&mut self, target: &ProcTarget, cmd: Metric<String>) {
        if let Some(ui) = &mut self.proc_detail
            && ui.target == *target
        {
            ui.command = DetailCmd::Ready(cmd);
        }
    }

    /// Stores the result of an async TCP/UDP socket query for an open Process Detail drawer.
    pub fn finish_proc_conns(
        &mut self,
        target: &ProcTarget,
        conns: Result<Vec<crate::collect::proc_net::ProcConn>, String>,
    ) {
        if let Some(ui) = &mut self.proc_detail
            && ui.target == *target
        {
            ui.conns = DetailConns::Ready(conns);
        }
    }

    /// Parent process name of `p` from the current process list (validating `create <= p.create`).
    pub fn parent_name_of(&self, p: &Proc) -> Option<String> {
        let Some(Ok(list)) = self.procs.as_deref() else {
            return None;
        };
        list.iter()
            .find(|q| q.pid == p.parent && q.pid != p.pid && q.create <= p.create)
            .map(|q| q.name.clone())
    }

    /// Subtree targets for a specific process (used by `a`/`n` inside the Process Detail modal).
    pub fn subtree_of(&self, target: &ProcTarget) -> Vec<ProcTarget> {
        if let Some(Ok(list)) = self.procs.as_deref()
            && let Some(p) = list
                .iter()
                .find(|p| p.pid == target.pid && p.create == target.create)
        {
            return subtree_targets(list, p);
        }
        vec![target.clone()]
    }

    /// Prepares an on-demand command-line read for the open Process Detail drawer, applying the
    /// same RTSS anticheat safety guard as GPU runtime inspection.
    pub(super) fn request_proc_command(&mut self) -> Option<(ProcTarget, Vec<u32>)> {
        let protected = self.protected_pids();
        let ui = self.proc_detail.as_mut()?;
        if !matches!(ui.command, DetailCmd::Idle) {
            return None;
        }
        let Some(hooked) = protected else {
            ui.command = DetailCmd::Ready(crate::model::neutral(
                "skipped: waiting for RTSS to list the hooked apps (anticheat safety)",
            ));
            return None;
        };
        ui.command = DetailCmd::Loading;
        Some((ui.target.clone(), hooked))
    }

    /// `true` quando a CPU tem SMT/Hyper-Threading (`logical == cores * 2`).
    pub fn cpu_has_smt(&self) -> bool {
        self.fast
            .as_ref()
            .and_then(|f| f.cpu.as_ref().ok())
            .and_then(|c| c.topology.as_ref().ok())
            .is_some_and(|t| t.cores > 0 && t.logical == t.cores * 2)
    }

    /// Processo selecionado na aba Processos seguido de toda a sua subárvore de descendentes.
    pub fn selected_proc_tree(&self) -> Option<Vec<ProcTarget>> {
        let Some(Ok(list)) = self.procs.as_deref() else {
            return None;
        };
        let rows = procs_tab::proc_rows(self, list);
        let i = self.proc_table.cursor.peek(rows.len())?;
        Some(subtree_targets(list, &list[rows[i].idx as usize]))
    }

    /// Processo da linha selecionada na aba Processos (na ordem e com o filtro da tela).
    pub fn selected_proc(&self) -> Option<Proc> {
        let Some(Ok(list)) = self.procs.as_deref() else {
            return None;
        };
        let rows = procs_tab::proc_rows(self, list);
        self.proc_table
            .cursor
            .peek(rows.len())
            .map(|i| list[rows[i].idx as usize].clone())
    }

    /// Zera os extremos da sessão (tecla `r`). O histórico do jogo também: só o `r` o zera
    /// (jogos trocam de executável e congelam ao carregar, e isso não deve apagar o gráfico).
    pub fn reset_session(&mut self) {
        self.session = Session::default();
        self.game_fps = Series::default();
        self.game_real = Series::default();
        self.game_ft = Series::default();
        self.pending_fps = None;
        self.pending_ft = None;
    }

    /// Nova coleta da thread rápida: guarda, alimenta os históricos (inclusive os do jogo, no
    /// mesmo ritmo) e os extremos da sessão.
    pub fn push_fast(&mut self, f: impl Into<Arc<Fast>>) {
        let f = f.into();
        let step = self.interval_ms.max(100);
        let new_bucket = if self.coarse_started {
            self.coarse_bucket_ms = self.coarse_bucket_ms.saturating_add(step);
            if self.coarse_bucket_ms >= COARSE_STEP_MS {
                self.coarse_bucket_ms %= COARSE_STEP_MS;
                true
            } else {
                false
            }
        } else {
            self.coarse_started = true;
            true
        };
        let usage = |m: &Metric<f64>| m.as_ref().map_or(f64::NAN, |v| v / 100.0);
        if let Ok(c) = &f.cpu {
            self.cpu.push_timed(usage(&c.usage), new_bucket);
            self.cpu_kernel.push_timed(usage(&c.kernel), new_bucket);
            if let Ok(v) = &c.usage {
                self.session.cpu.update(*v);
            }
            if let Ok(per) = &c.per_logical {
                self.cores.resize_with(per.len(), Series::default);
                self.cores_kernel.resize_with(per.len(), Series::default);
                let kern = c.kernel_per_logical.as_ref().ok();
                for (i, (s, v)) in self.cores.iter_mut().zip(per).enumerate() {
                    s.push_timed(v / 100.0, new_bucket);
                    let k = kern.and_then(|k| k.get(i)).copied().unwrap_or(0.0);
                    self.cores_kernel[i].push_timed(k / 100.0, new_bucket);
                }
            }
        }
        if let Ok(s) = &f.cpu_sensors {
            if let Ok(t) = &s.tctl {
                self.session.tctl.update(*t);
            }
            if let Ok(w) = &s.package_power {
                self.session.cpu_power.update(*w);
            }
        }
        if let Ok(list) = &f.gpus {
            self.gpu.resize_with(list.len(), Series::default);
            for (s, g) in self.gpu.iter_mut().zip(list) {
                let (_, v) = busiest_engine(g);
                let any = [&g.usage, &g.encoder, &g.decoder].iter().any(|m| m.is_ok());
                s.push_timed(
                    if any { f64::from(v) / 100.0 } else { f64::NAN },
                    new_bucket,
                );
            }
            self.gpu_video.resize_with(list.len(), Default::default);
            for (s, g) in self.gpu_video.iter_mut().zip(list) {
                let ok = |m: &Metric<u32>| m.as_ref().ok().copied();
                let all = [
                    ok(&g.encoder),
                    ok(&g.decoder),
                    ok(&g.mem_activity),
                    ok(&g.usage),
                    g.other_engine.as_ref().ok().map(|(_, v)| *v),
                    g.other_engine_2.as_ref().ok().map(|(_, v)| *v),
                ];
                for (s, m) in s.iter_mut().zip(all) {
                    s.push_timed(m.map_or(f64::NAN, |v| f64::from(v) / 100.0), new_bucket);
                }
            }
        }
        // A GPU selecionada sumiu (eGPU desconectada): volta para a primeira, com os extremos
        // zerados (senão os da antiga recebem os valores da nova).
        if let Ok(list) = &f.gpus
            && !list.is_empty()
            && self.gpu_sel >= list.len()
        {
            // `fast` ainda é a coleta anterior: a lista da aba vem da lenta, já pelo índice 0.
            self.select_gpu(0);
        }
        if let Ok(list) = &f.gpus
            && let Some(g) = list.get(self.gpu_index(list.len()))
        {
            let (_, v) = busiest_engine(g);
            if [&g.usage, &g.encoder, &g.decoder].iter().any(|m| m.is_ok()) {
                self.session.gpu.update(f64::from(v));
            }
            if let Ok(t) = &g.temp {
                self.session.gpu_temp.update(f64::from(*t));
            }
            if let Ok((p, _)) = &g.power {
                self.session.gpu_power.update(*p);
            }
            if let Ok((u, _)) = &g.dedicated {
                let used = if g.power_is_apu
                    && let Ok((su, _)) = &g.shared
                {
                    u.saturating_add(*su)
                } else {
                    *u
                };
                self.session.vram.update(used as f64);
            }
            if let Ok((c, _)) = &g.clock_graphics {
                self.session.gfx_clock.update(f64::from(*c));
            }
        }
        if let Ok(m) = &f.memory {
            if let Ok(u) = &m.used {
                self.session.ram.update(*u as f64);
            }
            if let Ok((c, _)) = &m.commit {
                self.session.commit.update(*c as f64);
            }
        }
        if let Ok(list) = &f.disks {
            self.disks
                .retain(|n, _| list.iter().any(|d| d.number == *n));
            for d in list {
                self.disks
                    .entry(d.number)
                    .or_default()
                    .push_timed(usage(&d.active), new_bucket);
            }
        }
        if let Ok(list) = &f.nics {
            self.send.retain(|a, _| list.iter().any(|n| &n.alias == a));
            self.recv.retain(|a, _| list.iter().any(|n| &n.alias == a));
            // The alias key is cloned only the first time a NIC appears.
            fn slot<'m, V: Default>(map: &'m mut HashMap<String, V>, alias: &str) -> &'m mut V {
                if !map.contains_key(alias) {
                    map.insert(alias.to_owned(), V::default());
                }
                map.get_mut(alias).expect("inserted above")
            }
            for n in list {
                let v = |m: &Metric<f64>| m.as_ref().copied().unwrap_or(f64::NAN);
                slot(&mut self.send, &n.alias).push_timed(v(&n.send), new_bucket);
                slot(&mut self.recv, &n.alias).push_timed(v(&n.recv), new_bucket);
                if let Ok(s) = &n.send {
                    slot(&mut self.session.send, &n.alias).update(*s);
                }
                if let Ok(r) = &n.recv {
                    slot(&mut self.session.recv, &n.alias).update(*r);
                }
            }
        }
        // Jogo no ritmo da UI: 1 ponto por tick (FPS mais recente; pior frametime do tick),
        // enquanto houver jogo em foco, mesmo sem dado novo no tick (intervalo menor que o do
        // RTSS, ou jogo congelado: FPS atual, 0 sem frames no último segundo). As duas séries
        // andam juntas; frametime sem frame no tick é lacuna (NaN), nunca um 0 ms falso. No
        // ocioso (sem jogo em foco), quando já há histórico, empurra lacuna (NaN) para os
        // gráficos continuarem andando com o tempo e o trecho antigo sair pela esquerda.
        let (fps, ft) = (self.pending_fps.take(), self.pending_ft.take());
        let game = self.fps.as_ref().and_then(|f| f.game.as_ref().ok());
        if game.is_some() || fps.is_some() || ft.is_some() {
            let now = game.and_then(|g| g.fps.as_ref().ok().copied());
            self.game_fps
                .push_timed(fps.or(now).unwrap_or(0.0), new_bucket);
            // Frames reais (frame gen): a parte de baixo do gráfico de FPS, mais escura.
            let real = game.and_then(|g| g.framegen).map(|fg| fg.real_fps);
            self.game_real
                .push_timed(real.unwrap_or(f64::NAN), new_bucket);
            self.game_ft.push_timed(ft.unwrap_or(f64::NAN), new_bucket);
        } else if !self.game_fps.is_empty() {
            self.game_fps.push_timed(f64::NAN, new_bucket);
            self.game_real.push_timed(f64::NAN, new_bucket);
            self.game_ft.push_timed(f64::NAN, new_bucket);
            // Depois que toda a série antiga rolou para fora do histórico, limpa para o ocioso
            // voltar ao estado inicial sem rótulos de escala vazios.
            if !self.game_fps.has_finite() && !self.game_ft.has_finite() {
                self.game_fps.clear();
                self.game_real.clear();
                self.game_ft.clear();
            }
        }
        let thresholds = AlertThresholds {
            cpu_temp_c: self.cpu_temp_alert_c,
            gpu_temp_c: self.gpu_temp_alert_c,
        };
        self.events.update_fast(&self.clock, step, &f, thresholds);
        self.events.update_game(
            &self.clock,
            step,
            self.fps.as_deref(),
            self.fps_drop_alert_pct,
        );
        self.fast = Some(f);
        self.update_sensors(step);
    }

    /// Novo estado do RTSS (a cada 250 ms com jogo): o número de FPS atualiza na hora; os
    /// gráficos esperam o tick da UI.
    pub fn push_fps(&mut self, s: impl Into<Arc<Fps>>) {
        let s = s.into();
        if let Ok(g) = &s.game {
            if let Ok(v) = &g.fps {
                self.pending_fps = Some(*v);
                self.session.fps.update(*v);
            }
            // Extremos do frametime: o melhor e o pior frame vistos (coerentes com o atual).
            if let Ok((_, lo, hi)) = &g.frametime {
                self.session.ft.update(*lo);
                self.session.ft.update(*hi);
            }
            if let Some(p) = g.peak_ms {
                self.pending_ft = Some(self.pending_ft.map_or(p, |q| q.max(p)));
            }
        }
        self.fps = Some(s);
    }

    /// Mínimo, máximo e histórico de longo prazo (5 s/ponto, até 1 h) de cada sensor, pelo mesmo
    /// percurso numérico da aba Sensores (`sensors_tab::walk_numeric`): só a identidade e o valor,
    /// sem montar texto.
    /// `advance_ms > 0` (coleta rápida) avança o relógio dos baldes de temperatura; `0` (coleta
    /// lenta) apenas atualiza min/max e o balde corrente.
    fn update_sensors(&mut self, advance_ms: u64) {
        let mut map = std::mem::take(&mut self.session.sensors);
        let mut temps = std::mem::take(&mut self.session.temps);
        let mut bucket_ms = self.session.temp_bucket_ms;
        let mut buckets = self.session.temp_buckets;

        let mut new_bucket = false;
        if buckets > 0 && advance_ms > 0 {
            bucket_ms = bucket_ms.saturating_add(advance_ms);
            if bucket_ms >= TEMP_STEP_MS {
                bucket_ms %= TEMP_STEP_MS;
                buckets = (buckets + 1).min(TEMP_HISTORY);
                new_bucket = true;
                for series in temps.values_mut() {
                    series.push_bucket(f64::NAN);
                }
            }
        }

        let mut saw_temp = false;
        // Disk readings change only with the slow collection: a fast tick walks them only to
        // seed a new temperature bucket.
        let include_disks = advance_ms == 0 || new_bucket;
        super::sensors_tab::walk_numeric(self, include_disks, &mut |id, now, is_temp| {
            if let Some(v) = now {
                map.entry(id).or_default().update(v);
                if is_temp {
                    saw_temp = true;
                    temps.entry(id).or_default().update_current(v);
                }
            }
        });
        if buckets == 0 && saw_temp {
            buckets = 1;
            bucket_ms = 0;
        }
        self.session.sensors = map;
        self.session.temps = temps;
        self.session.temp_bucket_ms = bucket_ms;
        self.session.temp_buckets = buckets;
    }
}

/// Leitura de runtimes pedida pela interface, feita numa thread à parte (abrir um processo
/// travado não congela a tela).
#[derive(Debug, PartialEq, Eq)]
pub struct RuntimeJob {
    pub pid: u32,
    pub name: String,
    pub create: Option<u64>,
    pub protected: Vec<u32>,
}

impl RuntimeJob {
    pub fn run(&self) -> Metric<Vec<&'static str>> {
        crate::collect::modules::runtimes(self.pid, &self.name, self.create, &self.protected)
    }
}

/// Caixas da aba Geral que a tecla `z` amplia, na ordem em que ela as percorre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zoom {
    Cpu,
    Gpu,
    Net,
    Disks,
    Game,
}

impl Zoom {
    const ALL: [Self; 5] = [Self::Cpu, Self::Gpu, Self::Net, Self::Disks, Self::Game];

    /// Próxima caixa; depois da última, a aba volta ao normal. Com `hide_game`, pula `Game`.
    pub fn next(z: Option<Self>, hide_game: bool) -> Option<Self> {
        let mut cur = match z {
            None => Some(Self::ALL[0]),
            Some(z) => {
                let i = Self::ALL.iter().position(|x| *x == z).unwrap_or(0);
                Self::ALL.get(i + 1).copied()
            }
        };
        if hide_game && cur == Some(Self::Game) {
            cur = None;
        }
        cur
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Cpu => "cpu + memory",
            Self::Gpu => "gpu",
            Self::Net => "net",
            Self::Disks => "disks",
            Self::Game => "game",
        }
    }
}

/// Onde cada coisa clicável ficou no último desenho (o mouse só acelera o que o teclado faz).
#[derive(Default)]
pub struct Hits {
    /// Abas na barra do topo: (coluna inicial, coluna final exclusiva, aba).
    pub tabs: Vec<(u16, u16, Tab)>,
    /// Clickable `[F2 Options]` button on row 0: `(start_col, end_col_exclusive)`.
    pub options_btn: Option<(u16, u16)>,
    /// Lista da aba Processos ou GPU.
    pub list: Option<ListHit>,
    /// Clickable buttons inside the docked Process Detail drawer (`2 Processes`).
    pub proc_detail: Option<ProcDetailHit>,
    /// Clickable buttons inside the docked GPU Process Detail drawer (`3 GPU`).
    pub gpu_detail: Option<GpuDetailHit>,
    /// Áreas clicáveis do balão ativo (afinidade, prioridade ou opções).
    pub modal: Option<ModalHit>,
}

impl Hits {
    /// Forgets the last frame's areas, keeping the tab list's allocation for the next frame.
    pub fn clear(&mut self) {
        let mut tabs = std::mem::take(&mut self.tabs);
        tabs.clear();
        *self = Self {
            tabs,
            ..Self::default()
        };
    }
}

/// Clickable regions inside the docked Process Detail bottom drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcDetailHit {
    pub close_btn: Option<Rect>,
    pub open_btn: Option<Rect>,
    pub cmd_btn: Option<Rect>,
}

/// Clickable regions inside the docked GPU Process Detail bottom drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuDetailHit {
    pub close_btn: Option<Rect>,
    pub open_btn: Option<Rect>,
    pub runtimes_btn: Option<Rect>,
}

/// Clickable regions of a single row in the Options modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptionItemHit {
    pub row: Rect,
    pub prev: Option<Rect>,
    pub next: Option<Rect>,
    pub idx: usize,
}

/// Áreas clicáveis nos balões interativos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModalHit {
    Affinity {
        scope_single: Option<Rect>,
        scope_tree: Option<Rect>,
        cells: Vec<(Rect, usize)>,
    },
    Priority {
        scope_single: Option<Rect>,
        scope_tree: Option<Rect>,
        rows: Vec<(Rect, usize)>,
    },
    Options {
        sections: Vec<(Rect, OptionsSection)>,
        items: Vec<OptionItemHit>,
    },
}

pub struct ListHit {
    /// Linha do cabeçalho e as colunas visíveis: (início, fim exclusivo, índice da coluna).
    pub header_y: u16,
    pub cols: Vec<(u16, u16, usize)>,
    /// Linhas de dados visíveis e a primeira linha da lista que aparece nelas.
    pub body: Rect,
    pub offset: usize,
    pub len: usize,
}

/// Tempo em que a mensagem de uma ação fica na tela.
pub const TOAST_FOR: std::time::Duration = std::time::Duration::from_secs(6);

/// Estado da atualização na tela.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateUi {
    /// Versão nova encontrada: pergunta.
    Offer(String),
    /// Baixando, conferindo e trocando.
    Applying(String),
}

#[cfg(test)]
mod temp_history_tests {
    use super::*;

    #[test]
    fn temp_series_preserva_pico_no_balde_e_no_max_pooling_de_1h() {
        let mut s = TempSeries::default();
        // 800 baldes (> TEMP_HISTORY = 720): descarta os mais antigos e mantém 720.
        for i in 0..800usize {
            s.push_bucket(40.0);
            if i == 500 {
                // Pico curto dentro do balde 500: deve prevalecer sobre 40.0 e sobre 55.0.
                s.update_current(90.0);
                s.update_current(55.0);
            }
        }
        assert_eq!(s.0.len(), TEMP_HISTORY);
        // Comprime 720 baldes em 60 pontos (como num gráfico de 30 colunas em braille):
        // o pico de 90 °C (normalizado = 1.0 para limite 90 °C) não pode sumir.
        let pts = s.sample_normalized(90.0, 60);
        assert_eq!(pts.len(), 60);
        assert!(
            pts.iter().any(|&v| (v - 1.0).abs() < 1e-6),
            "pico de 90 °C deveria ser preservado no max-pooling: {pts:?}"
        );
    }

    #[test]
    fn temp_series_mantem_lacuna_nan() {
        let mut s = TempSeries::default();
        s.push_bucket(50.0);
        s.push_bucket(f64::NAN);
        s.push_bucket(60.0);
        let pts = s.sample_normalized(100.0, 10);
        assert_eq!(pts.len(), 3);
        assert!(pts[0].is_finite() && pts[1].is_nan() && pts[2].is_finite());
    }
}

#[cfg(test)]
mod temp_history_properties {
    use super::*;
    use proptest::prelude::*;

    fn reading() -> impl Strategy<Value = f64> {
        prop_oneof![1 => Just(f64::NAN), 8 => 0.0f64..130.0]
    }

    proptest! {
        /// Max-pooling keeps the window bounded, every point in 0..=1 or a gap, and the
        /// hottest reading of the hour visible whatever the width of the graph.
        #[test]
        fn pooling_keeps_the_peak(
            values in proptest::collection::vec(reading(), 0..1600),
            limit in 21.0f64..150.0,
            max_points in 1usize..400,
        ) {
            let mut s = TempSeries::default();
            for &v in &values {
                s.push_bucket(v);
            }
            prop_assert!(s.0.len() <= TEMP_HISTORY);
            let kept: Vec<f64> = s.0.iter().copied().map(f64::from).collect();
            let pts = s.sample_normalized(limit, max_points);
            prop_assert_eq!(pts.len(), kept.len().min(max_points));
            prop_assert!(pts.iter().all(|v| v.is_nan() || (0.0..=1.0).contains(v)));
            let peak = kept.iter().copied().filter(|v| v.is_finite()).reduce(f64::max);
            let shown = pts.iter().copied().filter(|v| v.is_finite()).reduce(f32::max);
            let span = (limit - 20.0).max(1.0);
            let expected = peak.map(|t| ((t - 20.0) / span).clamp(0.0, 1.0) as f32);
            prop_assert_eq!(shown, expected);
            prop_assert_eq!(s.has_finite(), peak.is_some());
        }

        /// A reading inside the current bucket only raises it; a gap is filled by the first
        /// reading.
        #[test]
        fn current_bucket_keeps_its_maximum(first in reading(), later in reading()) {
            let mut s = TempSeries::default();
            s.push_bucket(first);
            s.update_current(later);
            let last = f64::from(*s.0.back().expect("one bucket"));
            let expected = match (first.is_finite(), later.is_finite()) {
                (true, true) => first.max(later),
                (true, false) => first,
                (false, true) => later,
                (false, false) => f64::NAN,
            };
            let expected = f64::from(expected as f32);
            prop_assert!(last == expected || (last.is_nan() && expected.is_nan()));
            prop_assert_eq!(s.0.len(), 1);
        }
    }
}

#[cfg(test)]
mod graph_window_tests {
    use super::*;

    #[test]
    fn auto_borrows_raw_and_fixed_window_preserves_spikes_and_right_aligns() {
        let mut s = Series::default();
        for i in 0..300u32 {
            let v = if i == 123 { 0.95 } else { 0.10 };
            s.push_timed(v, i % 5 == 0);
        }
        // Auto borrows raw directly without allocation.
        let auto = s.window_samples(GraphWindow::Auto, 1000, 60);
        assert!(matches!(auto, GraphPts::Borrowed(_)));
        assert_eq!(auto.samples().len(), 300);

        // 5 min at 1000 ms (300 samples) into 60 sub-columns: max-pooling preserves the 0.95 spike.
        let win5 = s.window_samples(GraphWindow::Min5, 1000, 60);
        assert_eq!(win5.samples().len(), 60);
        let peak = win5
            .samples()
            .iter()
            .filter(|v| v.is_finite())
            .reduce(f32::max);
        assert_eq!(peak, Some(0.95));

        // 15 min at 1000 ms (900 samples) with only 300 samples recorded: left 2/3 is NaN, right 1/3 holds data.
        let win15 = s.window_samples(GraphWindow::Min15, 1000, 90);
        let win15: Vec<f32> = win15.samples().iter().collect();
        assert_eq!(win15.len(), 90);
        assert!(win15[..60].iter().all(|v| v.is_nan()));
        assert!(win15[60..].iter().all(|v| v.is_finite()));
        assert_eq!(
            win15
                .iter()
                .copied()
                .filter(|v| v.is_finite())
                .reduce(f32::max),
            Some(0.95)
        );
    }

    #[test]
    fn coarse_ring_covers_15_minutes_at_100ms_interval() {
        let mut s = Series::default();
        // 3000 ticks at 100 ms = 300 s (5 min); raw only holds the last 100 s (1000 ticks).
        // Put a spike at t = 50 s (tick 500): already evicted from `raw`, preserved in `coarse`!
        let mut bucket_ms = 0u64;
        for tick in 0..3000u32 {
            let new_bucket = if tick == 0 {
                true
            } else {
                bucket_ms += 100;
                if bucket_ms >= COARSE_STEP_MS {
                    bucket_ms %= COARSE_STEP_MS;
                    true
                } else {
                    false
                }
            };
            let v = if tick == 500 { 0.88 } else { 0.05 };
            s.push_timed(v, new_bucket);
        }
        // Raw ring no longer contains tick 500.
        assert!(s.values().iter().all(|v| v < 0.1));
        // 5 min window at 100 ms switches to the coarse 5 s ring and recovers the 0.88 spike.
        let win5 = s.window_samples(GraphWindow::Min5, 100, 60);
        assert_eq!(win5.samples().len(), 60);
        assert_eq!(
            win5.samples()
                .iter()
                .filter(|v| v.is_finite())
                .reduce(f32::max),
            Some(0.88)
        );
        assert_eq!(
            s.window_max(GraphWindow::Min5, 100, 120),
            f64::from(0.88_f32)
        );
        assert!(s.has_finite_in_window(GraphWindow::Min5, 100, 120));
    }

    #[test]
    fn push_past_history_keeps_fifo_order_across_the_wrap() {
        let mut s = Series::default();
        for i in 0..1500u16 {
            s.push_timed(f64::from(i), i % 5 == 0);
        }
        // Wrapped ring: two halves, never made contiguous, still oldest first.
        let (a, b) = s.raw.as_slices();
        assert!(!b.is_empty(), "the ring should have wrapped");
        let want: Vec<f32> = (500..1500u16).map(f32::from).collect();
        let joined: Vec<f32> = a.iter().chain(b).copied().collect();
        assert_eq!(joined, want);
        let v = s.values();
        assert_eq!(v.len(), HISTORY);
        assert_eq!(v.iter().collect::<Vec<_>>(), want);
        assert_eq!(v.get(0), Some(500.0));
        assert_eq!(v.get(a.len()), Some(want[a.len()]));
        assert_eq!(v.get(HISTORY - 1), Some(1499.0));
        assert!(v.get(HISTORY).is_none());
        for n in [0, 1, 7, b.len(), b.len() + 1, 999, 1000, 5000] {
            let t: Vec<f32> = v.tail(n).iter().collect();
            assert_eq!(t, want[want.len() - n.min(want.len())..]);
        }
        assert_eq!(s.max_of(10), 1499.0);
        assert_eq!(s.max_of(0), 0.0);
        let auto = s.window_samples(GraphWindow::Auto, 1000, 60);
        assert!(matches!(auto, GraphPts::Borrowed(_)));
        assert_eq!(auto.samples().iter().collect::<Vec<_>>(), want);
        // 1 min at 1 s = the last 60 samples, max-pooled into 30 slots.
        let win1: Vec<f32> = s
            .window_samples(GraphWindow::Min1, 1000, 30)
            .samples()
            .iter()
            .collect();
        let expected: Vec<f32> = (0..30u16).map(|i| f32::from(1441 + 2 * i)).collect();
        assert_eq!(win1, expected);
        assert_eq!(s.window_max(GraphWindow::Min1, 1000, 0), 1499.0);
        assert!(s.has_finite_in_window(GraphWindow::Auto, 1000, 3));
        assert!(s.has_finite_in_window(GraphWindow::Min1, 1000, 0));
        assert!(!s.has_finite_in_window(GraphWindow::Auto, 1000, 0));
        // Gaps that cross the wrap boundary.
        for _ in 0..200 {
            s.push_timed(f64::NAN, false);
        }
        assert!(!s.has_finite_in(200));
        assert!(s.has_finite_in(201));
    }

    #[test]
    fn leading_gaps_hold_no_memory_and_values_narrow_safely() {
        let mut s = Series::default();
        for _ in 0..1500 {
            s.push_timed(f64::NAN, true);
        }
        // Counted, not stored: same length as before, no heap.
        assert!(!s.is_empty());
        assert_eq!(s.values().len(), HISTORY);
        assert!(s.values().iter().all(f32::is_nan));
        assert_eq!((s.raw.capacity(), s.coarse.capacity()), (0, 0));
        assert!(!s.has_finite_in(HISTORY));
        s.push_timed(1e300, true);
        s.push_timed(-1e300, false);
        s.push_timed(f64::NAN, false);
        s.push_timed(f64::INFINITY, false);
        let v: Vec<f32> = s.values().iter().collect();
        assert_eq!(v.len(), HISTORY);
        assert!(v[..HISTORY - 4].iter().all(|x| x.is_nan()));
        assert_eq!(v[HISTORY - 4..HISTORY - 2], [f32::MAX, f32::MIN]);
        assert!(v[HISTORY - 2].is_nan());
        assert_eq!(v[HISTORY - 1], 0.0, "an infinity is stored as 0, as before");
        s.clear();
        assert!(s.is_empty() && s.values().is_empty());
    }
}

#[cfg(test)]
mod series_properties {
    use super::*;
    use proptest::prelude::*;

    /// The history as it was before the rings stopped storing leading gaps (and before `f32`
    /// storage): every sample stored, oldest dropped when full.
    #[derive(Default)]
    struct Reference {
        raw: VecDeque<f32>,
        coarse: VecDeque<f32>,
    }

    impl Reference {
        fn push_timed(&mut self, v: f64, new_bucket: bool) {
            push_ring(&mut self.raw, HISTORY, narrow(v));
            let c = if v.is_finite() { narrow(v) } else { f32::NAN };
            if new_bucket || self.coarse.is_empty() {
                push_ring(&mut self.coarse, COARSE_HISTORY, c);
            } else if c.is_finite()
                && let Some(last) = self.coarse.back_mut()
            {
                *last = if last.is_finite() { last.max(c) } else { c };
            }
        }
    }

    fn same(a: Samples<'_>, b: &VecDeque<f32>) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b.iter().copied())
                .all(|(x, y)| x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan()))
    }

    fn sample() -> impl Strategy<Value = f64> {
        prop_oneof![
            4 => Just(f64::NAN),
            1 => Just(f64::INFINITY),
            6 => 0.0f64..2.0,
        ]
    }

    proptest! {
        /// Counting leading gaps instead of storing them changes no sample a reader sees, in
        /// either ring, across the wrap and after `clear`.
        #[test]
        fn counted_gaps_match_stored_history(
            lead in 0usize..1300,
            values in proptest::collection::vec((sample(), any::<bool>()), 0..1400),
            clear_at in proptest::option::of(0usize..1400),
        ) {
            let mut s = Series::default();
            let mut r = Reference::default();
            let ticks = std::iter::repeat_n((f64::NAN, false), lead).chain(values);
            for (i, (v, nb)) in ticks.enumerate() {
                if clear_at == Some(i) {
                    s.clear();
                    r = Reference::default();
                }
                s.push_timed(v, nb);
                r.push_timed(v, nb);
            }
            prop_assert!(same(s.values(), &r.raw));
            prop_assert!(same(ring(s.coarse_gaps, &s.coarse), &r.coarse));
            prop_assert_eq!(s.is_empty(), r.raw.is_empty());
        }
    }
}
