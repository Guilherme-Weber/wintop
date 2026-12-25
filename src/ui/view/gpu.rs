//! Caixa da GPU: engine dominante, grade de engines, termômetro vertical, leituras da placa e
//! seção de VRAM (por categoria, compartilhada e física do NVML) separada por divisor.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::state::{MinMax, Series, Session, State};
use super::{
    BarValue, TEMP_BAR_W, bar_line, bar_sep, bar_value, bar_values, boxed, boxed_subject, brief,
    col_label, col_w, draw_bar_row, draw_temp_bar, empty_box, faded, failed_span, label, line,
    metric, metric_styled, minmax, missing, put, section_divider, sep, temp_color, text,
    usage_pct_style, v_divider, with_failure, with_window_label, wrap,
};
use crate::fmt::{bytes, num};
use crate::i18n::tr;
use crate::model::{Gpu, Metric, Missing, VramBreakdown, VramKind};
use crate::ui::theme::th;
use crate::ui::widgets::{Graph, GraphColor, Segmented};
use crate::win::printable;
// --- GPU ---

/// Engine mais usada: 3D/compute, encoder/decoder (ou `codec` unificado na AMD VCN), como o
/// Task Manager mostra o máximo dos engines.
pub(super) fn busiest_engine(g: &Gpu) -> (&'static str, u32) {
    // Só engines com valor: uso geral em falha nunca vira um "0% 3D" falso (a falha aparece
    // na grade e nas causas da caixa).
    let mut best: Option<(&'static str, u32)> = g.usage.as_ref().ok().map(|v| (usage_name(g), *v));
    let video: &[(&'static str, &Metric<u32>)] = if g.unified_video {
        &[("codec", &g.encoder)]
    } else {
        &[("encode", &g.encoder), ("decode", &g.decoder)]
    };
    for &(name, m) in video {
        let Ok(v) = m else { continue };
        // Sem NVML o uso geral já é o máximo de todas as engines: no empate, a de vídeo é a
        // mais usada (com NVML a regra fica a mesma).
        best = match best {
            Some((_, b)) if *v > b || (*v > 0 && *v == b) => Some((name, *v)),
            None => Some((name, *v)),
            keep => keep,
        };
    }
    best.unwrap_or((usage_name(g), 0))
}

/// Nome do uso geral: "3D" no NVML; sem NVML é o máximo de todas as engines (cópia, vídeo,
/// compute), não só o 3D.
fn usage_name(g: &Gpu) -> &'static str {
    if g.no_nvml.is_some() { "util" } else { "3D" }
}

fn engine_color(name: &str) -> Color {
    match name {
        "encode" | "codec" => th().encode,
        "decode" => th().decode,
        _ => th().text,
    }
}

/// Largura padrão do painel de engines quando não há grade por núcleo da CPU de referência.
const PANEL_W: u16 = 30;

fn gpu_causes(g: &Gpu, width: u16) -> Vec<Line<'static>> {
    let mut causes: Vec<Line<'static>> = Vec::new();
    let mut engines = vec![(usage_name(g), &g.usage)];
    if g.unified_video {
        engines.push(("codec", &g.encoder));
    } else {
        engines.push(("encode", &g.encoder));
        engines.push(("decode", &g.decoder));
    }
    // Sem NVML, a causa da memória já está na linha do NVML (e ela nem entra na grade).
    if g.no_nvml.is_none() {
        engines.push(("mem act", &g.mem_activity));
    }
    for (name, m) in engines {
        if let Err(e @ Missing::Fail(_)) = m {
            causes.extend(wrap(
                vec![label(&format!("{name} ")), missing(e)],
                width,
                0,
                2,
            ));
        }
    }
    if let Err(e @ Missing::Fail(_)) = &g.other_engine {
        causes.extend(wrap(vec![label("other engine "), missing(e)], width, 0, 2));
    }
    if g.unified_video
        && let Err(e @ Missing::Fail(_)) = &g.other_engine_2
    {
        causes.extend(wrap(vec![label("other engine "), missing(e)], width, 0, 2));
    }
    // `drv` e `VBIOS` não ocupam linha na aba Geral (ficam em Sensores), mas falhas aparecem.
    if let Err(e @ Missing::Fail(_)) = &g.driver {
        causes.extend(wrap(vec![label("drv "), missing(e)], width, 0, 2));
    }
    if g.no_nvml.is_none()
        && let Err(e @ Missing::Fail(_)) = &g.vbios
    {
        causes.extend(wrap(vec![label("VBIOS "), missing(e)], width, 0, 2));
    }
    causes
}

/// Combina `phys` (NVML) com `session VRAM` na mesma linha (`phys ... │ session VRAM ...`)
/// quando `include_session` está ativo, economizando 1 linha vertical para a legenda de `shared`.
fn phys_and_session_lines(
    st: &State,
    phys_spans: Option<&[Span<'static>]>,
    width: u16,
    include_session: bool,
) -> Vec<Line<'static>> {
    let gb = |v: f64| bytes(v as u64);
    let has_session = include_session && st.session.vram.get().is_some();
    match (phys_spans, has_session) {
        (Some(p), true) => {
            let mut spans = p.to_vec();
            spans.extend([
                bar_sep(),
                label("session VRAM "),
                minmax(st.session.vram, gb),
            ]);
            wrap(spans, width, 0, vram_label_w())
        }
        (Some(p), false) => wrap(p.to_vec(), width, 0, vram_label_w()),
        (None, true) => wrap(
            vec![label("session VRAM "), minmax(st.session.vram, gb)],
            width,
            0,
            8,
        ),
        (None, false) => Vec::new(),
    }
}

/// Linhas e células da caixa da GPU pré-calculadas uma vez por quadro para `inner_w`:
/// evita recomputar `gpu_details`, `gpu_causes` e `engine_cells` em cada tentativa de
/// `snap_top_height` e de novo em `draw_gpu`.
pub(super) struct PreparedGpu {
    inner_w: u16,
    engine: &'static str,
    engine_v: u32,
    unified_vram: bool,
    details: GpuDetails,
    cells: Vec<EngineCell>,
    with_session: Vec<Line<'static>>,
    phys_only: Vec<Line<'static>>,
    /// Baseline legend height computed without `game_pid` so `snap_top_height` never shifts the
    /// Overview split (`top_h` / `game` box) when a game starts, allocates VRAM, or exits.
    /// `None` with a game: built on demand by `snap_legends`.
    snap_legends_h: Option<u16>,
    has_slow_vram: bool,
}

struct GpuLayout {
    card_h: u16,
    vram_h: u16,
    div_h: u16,
    avail_top: u16,
    use_session: bool,
}

impl PreparedGpu {
    fn layout_with_legends(&self, inner_h: u16, legends_h: u16) -> GpuLayout {
        let card_h = self.details.card.len() as u16;
        let bars_h = if self.unified_vram { 1 } else { 2 };
        let with_session_h = self.with_session.len() as u16;
        let phys_only_h = self.phys_only.len() as u16;
        let use_session = inner_h >= bars_h + legends_h + card_h + 1 + with_session_h + 4;
        let vram_extra_h = if use_session {
            with_session_h
        } else {
            phys_only_h
        };
        let vram_h = bars_h + legends_h + vram_extra_h;
        let div_h = u16::from(inner_h >= vram_h + card_h + 3);
        let avail_top = inner_h.saturating_sub(vram_h + card_h + div_h);
        GpuLayout {
            card_h,
            vram_h,
            div_h,
            avail_top,
            use_session,
        }
    }

    fn layout(&self, inner_h: u16) -> GpuLayout {
        let legends_h = (self.details.vram_legend.len() + self.details.shared_legend.len()) as u16;
        self.layout_with_legends(inner_h, legends_h)
    }

    /// Legend height for `snap_top_height`: without a game it is the one shown; with one, the
    /// game-free legends are built here, only when the split is recomputed.
    fn snap_legends(&self, st: &State) -> u16 {
        if let Some(h) = self.snap_legends_h {
            return h;
        }
        let slow = st
            .fast
            .as_ref()
            .and_then(|f| f.gpus.as_ref().ok())
            .and_then(|l| l.get(st.gpu_index(l.len())))
            .and_then(|g| st.slow_of(g));
        (vram_legend(slow.map(|s| &s.vram), None, self.inner_w).len()
            + vram_legend(slow.map(|s| &s.shared), None, self.inner_w).len()) as u16
    }

    pub(super) fn has_slow_vram(&self) -> bool {
        self.has_slow_vram
    }
}

/// Pré-calcula as linhas e engines da GPU exibida para a largura `gpu_w` (com bordas).
pub(super) fn prepare_gpu(st: &State, gpu_w: u16) -> Option<PreparedGpu> {
    let list = st.fast.as_ref()?.gpus.as_ref().ok()?;
    let g = list.get(st.gpu_index(list.len()))?;
    Some(prepare_gpu_inner(st, g, gpu_w.saturating_sub(2)))
}

fn prepare_gpu_inner(st: &State, g: &Gpu, inner_w: u16) -> PreparedGpu {
    let (engine, engine_v) = busiest_engine(g);
    let mut details = gpu_details(st, g, inner_w);
    // Falhas das engines e de drv/VBIOS inteiras na largura da caixa; a grade só leva marca curta.
    let causes = gpu_causes(g, inner_w);
    details.card.splice(0..0, causes);
    let with_session = phys_and_session_lines(st, details.phys_spans.as_deref(), inner_w, true);
    let phys_only = phys_and_session_lines(st, details.phys_spans.as_deref(), inner_w, false);
    let cells = engine_cells(g, engine);
    let unified_vram = g.power_is_apu && g.dedicated.is_ok() && g.shared.is_ok();
    let has_slow_vram = st.slow_of(g).is_some();
    let snap_legends_h = if unified_vram {
        Some(details.vram_legend.len() as u16)
    } else if details.game_pid.is_some() {
        None
    } else {
        Some((details.vram_legend.len() + details.shared_legend.len()) as u16)
    };
    PreparedGpu {
        inner_w,
        engine,
        engine_v,
        unified_vram,
        details,
        cells,
        with_session,
        phys_only,
        snap_legends_h,
        has_slow_vram,
    }
}

/// Ajusta `top_h` em no máximo ±3 linhas (dentro de `min_top..=max_top`) para que a altura da
/// área de gráficos da GPU divida exato pelo número de engines — eliminando qualquer linha em
/// branco acima de `clk` ou `── vram ──` e mantendo todas as engines com a mesma altura.
pub(super) fn snap_top_height(
    st: &State,
    prepared: Option<&PreparedGpu>,
    top_h: u16,
    min_top: u16,
    max_top: u16,
) -> u16 {
    let Some(p) = prepared else {
        return top_h;
    };
    let legends_h = p.snap_legends(st);
    let snap_layout = |inner_h: u16| p.layout_with_legends(inner_h, legends_h);
    let n_cells = p.cells.len() as u16;
    let avail_top = snap_layout(top_h.saturating_sub(2)).avail_top;
    if n_cells < 2 || avail_top < n_cells * 2 || avail_top.is_multiple_of(n_cells) {
        return top_h;
    }
    // Prefere o menor ajuste (favorecendo crescer os gráficos em empate).
    for delta in [1i16, -1, 2, -2, 3, -3] {
        let Ok(cand) = u16::try_from(i16::try_from(top_h).unwrap_or(0) + delta) else {
            continue;
        };
        if cand < min_top || cand > max_top {
            continue;
        }
        let avail = snap_layout(cand.saturating_sub(2)).avail_top;
        if n_cells >= 2 && avail >= n_cells * 2 && avail.is_multiple_of(n_cells) {
            return cand;
        }
    }
    top_h
}

/// Caixa da GPU. `core_graph_w`: largura do gráfico de cada célula por núcleo da CPU, para os
/// mini gráficos de copy/encode/decode/mem act terem a mesma largura (e altura idêntica entre si).
pub(super) fn draw_gpu(
    frame: &mut Frame<'_>,
    area: Rect,
    st: &State,
    core_graph_w: Option<u16>,
    prepared: Option<PreparedGpu>,
) {
    let gpus = st.fast.as_ref().map(|f| &f.gpus);
    let Some(Ok(list)) = gpus else {
        empty_box(frame, area, "gpu", gpus);
        return;
    };
    let sel = st.gpu_index(list.len());
    let Some(g) = list.get(sel) else {
        frame.render_widget(
            Paragraph::new(missing(&Missing::Fail("no GPU found".into()))).block(boxed("gpu", "")),
            area,
        );
        return;
    };
    // Com mais de uma GPU, a posição da exibida (tecla `g` troca).
    let gpu = if list.len() > 1 {
        format!("gpu {}/{}", sel + 1, list.len())
    } else {
        "gpu".to_string()
    };
    let right_label = with_window_label(st, "");
    let block = with_failure(
        // A engine ativa já está no cabeçalho do gráfico e no painel (em negrito).
        boxed_subject(&gpu, g.name.as_ref().ok().map(String::as_str), &right_label),
        g.name.as_ref().err(),
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let prep = match prepared {
        Some(p) if p.inner_w == inner.width => p,
        _ => prepare_gpu_inner(st, g, inner.width),
    };
    let gl = prep.layout(inner.height);
    let PreparedGpu {
        engine,
        engine_v,
        unified_vram,
        details,
        cells,
        with_session,
        phys_only,
        ..
    } = prep;
    // Sem altura para tudo, os extremos da VRAM saem primeiro (continuam na aba Sensores): as
    // leituras ao vivo têm prioridade.
    let vram_extra = if gl.use_session {
        with_session
    } else {
        phys_only
    };
    // Engines ao lado do gráfico, como a grade por lógico da CPU: o 3D (ou, com ele no gráfico
    // principal, a engine mais usada fora ele e o vídeo), encoder, decoder e a memória.
    let n_cells = cells.len() as u16;
    // Os detalhes (métricas) têm prioridade sobre a altura do gráfico; sem linhas em branco
    // acima de `clk` ou `── vram ──` (todo o espaço vai para os gráficos).
    let graph_min = n_cells.max(4).min(gl.avail_top.max(2));
    let [top, card_area, div_area, vram_area] = Layout::vertical([
        Constraint::Min(graph_min),
        Constraint::Length(gl.card_h),
        Constraint::Length(gl.div_h),
        Constraint::Length(gl.vram_h),
    ])
    .areas(inner);
    let div_h = gl.div_h;
    // Termômetro vertical à direita quando há espaço e leitura de temperatura (NVML).
    let gpu_temp = if g.no_nvml.is_none() {
        g.temp.as_ref().ok().copied()
    } else {
        None
    };
    // Largura do painel de engines = largura do gráfico por núcleo da CPU, ou `PANEL_W` quando a
    // CPU está em lista compacta / GPU ampliada.
    let target_panel_w = core_graph_w.map_or(PANEL_W, |w| w.max(12));
    let show_temp = gpu_temp.is_some() && top.width >= target_panel_w + 20 && top.height >= 4;
    let (top_main, temp_area) = if show_temp {
        let [left, t] = Layout::horizontal([
            Constraint::Min(target_panel_w + 14),
            Constraint::Length(TEMP_BAR_W),
        ])
        .areas(top);
        (left, Some(t))
    } else {
        (top, None)
    };
    if let (Some(t_val), Some(t_area)) = (gpu_temp, temp_area) {
        let limit = f64::from(g.temp_slowdown.as_ref().copied().unwrap_or(95));
        draw_temp_bar(frame, t_area, f64::from(t_val), limit);
    }
    let panel_w = target_panel_w.min(top_main.width.saturating_sub(12));
    let [graph, sep_col, panel] = Layout::horizontal([
        Constraint::Min(10),
        Constraint::Length(2),
        Constraint::Length(panel_w),
    ])
    .areas(top_main);
    v_divider(frame, sep_col.x, sep_col.y, sep_col.height, top_main);

    // Gráfico da engine dominante: valor colorido pela carga + nome + min/max na mesma linha
    // quando couber (libera +1 linha inteira para o gráfico).
    let mut head = if [&g.usage, &g.encoder, &g.decoder].iter().any(|m| m.is_ok()) {
        vec![
            Span::styled(
                format!("{engine_v}%"),
                usage_pct_style(f64::from(engine_v), true),
            ),
            Span::raw(" "),
            Span::styled(engine.to_string(), Style::new().fg(engine_color(engine))),
        ]
    } else {
        // Causa inteira nas linhas de baixo (`causes`).
        vec![brief(&g.usage, |v| format!("{v}%"))]
    };
    let mm = minmax(st.session.gpu, |v| format!("{}%", num(v, 0)));
    let head_w: usize = head.iter().map(Span::width).sum();
    let mm_w = mm.width();
    let graph_top = if mm_w == 0 {
        1
    } else if head_w + 2 + mm_w <= usize::from(graph.width) {
        head.extend([sep(), mm]);
        1
    } else if head_w + 1 + mm_w <= usize::from(graph.width) {
        head.extend([Span::raw(" "), mm]);
        1
    } else if graph.height >= 3 {
        line(frame, vec![mm], graph.x, graph.y + 1, graph.width, graph);
        2
    } else {
        1
    };
    line(frame, head, graph.x, graph.y, graph.width, graph);
    let gr = Rect::new(
        graph.x,
        graph.y + graph_top,
        graph.width.saturating_sub(1),
        graph.height.saturating_sub(graph_top),
    )
    .intersection(graph);
    let slots = usize::from(gr.width) * 2;
    let gpu_pts = st
        .gpu
        .get(sel)
        .map(|s| s.window_samples(st.prefs.graph_window, st.prefs.interval_ms, slots));
    frame.render_widget(
        Graph::new(
            gpu_pts
                .as_ref()
                .map_or_else(Default::default, |p| p.samples()),
            GraphColor::Height,
        )
        .with_baseline(th().dim),
        gr,
    );
    // Folga de 1 coluna antes do divisor do termômetro (espelhando a grade da CPU).
    let panel_draw = if show_temp {
        Rect::new(
            panel.x,
            panel.y,
            panel.width.saturating_sub(1),
            panel.height,
        )
    } else {
        panel
    };
    draw_engine_cells(
        frame,
        panel_draw,
        &cells,
        st.gpu_video.get(sel),
        (st.prefs.graph_window, st.prefs.interval_ms),
    );

    // Leituras da placa (clocks, temp, potência, ventoinhas, PCIe/driver) acima do divisor.
    put(frame, Paragraph::new(details.card), card_area, inner);
    if div_h > 0 {
        section_divider(frame, div_area, inner, "vram");
    }

    // VRAM por categoria, compartilhada por categoria, física (NVML) + extremos da sessão.
    // Em APUs integradas (`unified_vram`): uma única barra unificada (fixa + da RAM).
    let slow = st.slow_of(g);
    let b = vram_area;
    let mut y = 0u16;
    if unified_vram && let (Ok((du, dt)), Ok((su, st_tot))) = (&g.dedicated, &g.shared) {
        draw_unified_vram_bar(
            frame,
            Rect::new(b.x, b.y + y, b.width, 1),
            "VRAM",
            Some(vram_label_w()),
            (*du, *dt),
            (*su, *st_tot),
        );
        y += 1;
        for l in details.vram_legend {
            put(
                frame,
                Paragraph::new(l),
                Rect::new(b.x, b.y + y, b.width, 1),
                b,
            );
            y += 1;
        }
    } else {
        let ([ded_v, shr_v], min_text_w) = bar_values([&g.dedicated, &g.shared]);
        match (slow.map(|s| &s.vram), y < b.height) {
            (Some(Ok(v)), true) => vram_bar(
                frame,
                Rect::new(b.x, b.y + y, b.width, 1),
                "VRAM",
                (v, &details.vram_parts),
                &g.dedicated,
                ded_v,
                min_text_w,
            ),
            _ => bar_line(
                frame,
                b,
                y,
                "VRAM",
                Some(vram_label_w()),
                &g.dedicated,
                ded_v,
                min_text_w,
            ),
        }
        y += 1;
        for l in details.vram_legend {
            put(
                frame,
                Paragraph::new(l),
                Rect::new(b.x, b.y + y, b.width, 1),
                b,
            );
            y += 1;
        }
        match (slow.map(|s| &s.shared), y < b.height) {
            (Some(Ok(sv)), true) => vram_bar(
                frame,
                Rect::new(b.x, b.y + y, b.width, 1),
                "shared",
                (sv, &details.shared_parts),
                &g.shared,
                shr_v,
                min_text_w,
            ),
            _ => bar_line(
                frame,
                b,
                y,
                "shared",
                Some(vram_label_w()),
                &g.shared,
                shr_v,
                min_text_w,
            ),
        }
        y += 1;
        for l in details.shared_legend {
            put(
                frame,
                Paragraph::new(l),
                Rect::new(b.x, b.y + y, b.width, 1),
                b,
            );
            y += 1;
        }
    }
    for l in vram_extra {
        put(
            frame,
            Paragraph::new(l),
            Rect::new(b.x, b.y + y, b.width, 1),
            b,
        );
        y += 1;
    }
}

/// Uma engine da grade ao lado do gráfico da GPU: nome, valor e a série em `gpu_video`.
struct EngineCell {
    name: String,
    value: Metric<u32>,
    series: usize,
}

/// Séries de `gpu_video`: encoder/codec, decoder, memória, uso geral (3D) e as duas outras engines.
const SERIES_3D: usize = 3;
const SERIES_OTHER: usize = 4;
const SERIES_OTHER_2: usize = 5;

/// Nome curto de um tipo de engine do PDH ("Compute_0" → "compute 0").
pub(super) fn engine_label(t: &str) -> String {
    printable(&t.replace('_', " ").to_lowercase())
}

fn other_cell(m: &Metric<(String, u32)>, series: usize) -> EngineCell {
    EngineCell {
        name: m
            .as_ref()
            .map_or_else(|_| "other".into(), |(t, _)| engine_label(t)),
        value: m.as_ref().map(|(_, v)| *v).map_err(Clone::clone),
        series,
    }
}

/// Engines da grade: o 3D, ou a outra engine quando o 3D já é o gráfico principal; depois
/// encoder e decoder (ou, em vídeo unificado AMD VCN, `codec` + a 2ª outra engine mais usada)
/// e, quando suportada, a atividade da memória.
fn engine_cells(g: &Gpu, main: &str) -> Vec<EngineCell> {
    let video_is_main = matches!(main, "encode" | "decode" | "codec");
    let mut cells = if g.unified_video {
        if video_is_main || g.usage.is_err() {
            vec![
                EngineCell {
                    name: usage_name(g).into(),
                    value: g.usage.clone(),
                    series: SERIES_3D,
                },
                other_cell(&g.other_engine, SERIES_OTHER),
                other_cell(&g.other_engine_2, SERIES_OTHER_2),
            ]
        } else {
            vec![
                other_cell(&g.other_engine, SERIES_OTHER),
                EngineCell {
                    name: "codec".into(),
                    value: g.encoder.clone(),
                    series: 0,
                },
                other_cell(&g.other_engine_2, SERIES_OTHER_2),
            ]
        }
    } else {
        // O uso geral fica na grade quando não é o gráfico principal (vídeo dominante, ou ele em
        // falha); senão, a outra engine.
        let first = if video_is_main || g.usage.is_err() {
            EngineCell {
                name: usage_name(g).into(),
                value: g.usage.clone(),
                series: SERIES_3D,
            }
        } else {
            other_cell(&g.other_engine, SERIES_OTHER)
        };
        vec![
            first,
            EngineCell {
                name: "encode".into(),
                value: g.encoder.clone(),
                series: 0,
            },
            EngineCell {
                name: "decode".into(),
                value: g.decoder.clone(),
                series: 1,
            },
        ]
    };
    // Sem NVML ou quando o driver não informa atividade da memória (ex.: iGPU AMD), não entra.
    if g.no_nvml.is_none() && !matches!(g.mem_activity, Err(Missing::Neutral(_))) {
        cells.push(EngineCell {
            name: "mem act".into(),
            value: g.mem_activity.clone(),
            series: 2,
        });
    }
    cells
}

/// Grade das engines (uma coluna), no estilo da grade por lógico da CPU: rótulo e valor na 1ª
/// linha de cada célula e o gráfico com o gradiente embaixo, sempre com a mesma altura entre si
/// (sem distorcer uma engine maior que outra). Sem altura para gráfico, uma lista compacta.
fn draw_engine_cells(
    frame: &mut Frame<'_>,
    area: Rect,
    cells: &[EngineCell],
    series: Option<&[Series; 6]>,
    win: (crate::config::GraphWindow, u64),
) {
    let n = cells.len() as u16;
    if n == 0 || area.width == 0 || area.height == 0 {
        return;
    }
    let name_span = |c: &EngineCell, txt: String| -> Span<'static> {
        let color = match c.name.as_str() {
            "encode" | "codec" => th().encode,
            "decode" => th().decode,
            _ => th().label,
        };
        Span::styled(tr(&txt).into_owned(), Style::new().fg(color))
    };
    let head_w = |c: &EngineCell, w: usize| -> Vec<Span<'static>> {
        match &c.value {
            Ok(x) => {
                let s = format!("{x}%");
                let max_name = w.saturating_sub(s.len() + 1);
                let name: String = c.name.chars().take(max_name).collect();
                let pad = w.saturating_sub(name.chars().count() + s.len()).max(1);
                vec![
                    name_span(c, format!("{name}{:pad$}", "")),
                    faded(
                        Span::styled(s, usage_pct_style(f64::from(*x), false)),
                        *x == 0,
                    ),
                ]
            }
            // A causa inteira de uma falha está nas linhas de baixo da caixa.
            Err(Missing::Fail(_)) => {
                let f = failed_span();
                let fw = f.width();
                let max_name = w.saturating_sub(fw + 1);
                let name: String = c.name.chars().take(max_name).collect();
                let pad = w.saturating_sub(name.chars().count() + fw).max(1);
                vec![name_span(c, format!("{name}{:pad$}", "")), f]
            }
            Err(e) => vec![name_span(c, format!("{:<8} ", c.name)), missing(e)],
        }
    };
    let head_compact = |c: &EngineCell| -> Vec<Span<'static>> { head_w(c, 13) };
    let ch = area.height / n;
    if ch < 2 {
        // Lista compacta: uma engine por linha (a causa de uma falha quebra em mais linhas,
        // inteira); sem altura para isso, quebrando só entre uma engine e outra.
        let mut lines: Vec<Line<'static>> = cells
            .iter()
            .flat_map(|c| wrap(head_compact(c), area.width, 0, 8))
            .collect();
        if lines.len() > usize::from(area.height) {
            let spans: Vec<Span<'static>> = cells
                .iter()
                .enumerate()
                .flat_map(|(i, c)| {
                    let mut h = head_compact(c);
                    if i > 0 {
                        h.insert(0, Span::raw("  "));
                    }
                    h
                })
                .collect();
            lines = wrap(spans, area.width, 0, 0);
        }
        put(frame, Paragraph::new(lines), area, area);
        return;
    }
    // Todas as células com exatamente a mesma altura `ch` e o mesmo passo vertical. Quando a
    // altura é `n * ch + (n - 1)` (ex.: zoom), usa 1 linha uniforme entre células.
    let (ch, step) = if area.height >= n * 2 + (n - 1) && (area.height - (n - 1)).is_multiple_of(n)
    {
        let c = (area.height - (n - 1)) / n;
        (c, c + 1)
    } else {
        (ch, ch)
    };
    let cell_w = usize::from(area.width);
    for (k, c) in cells.iter().enumerate() {
        let y = area.y + k as u16 * step;
        let cell = Rect::new(area.x, y, area.width, ch).intersection(area);
        if let Err(e @ Missing::Neutral(_)) = &c.value {
            // Estado neutro: rótulo + "-" na 1ª linha e motivo quebrado em largura cheia abaixo
            // (evita coluna estreita de 2 letras quando o painel herda a largura de um núcleo).
            let max_name = cell_w.saturating_sub(2);
            let name: String = c.name.chars().take(max_name).collect();
            let pad = cell_w.saturating_sub(name.chars().count() + 1).max(1);
            line(
                frame,
                vec![
                    name_span(c, format!("{name}{:pad$}", "")),
                    Span::styled("-", Style::new().fg(th().neutral)),
                ],
                cell.x,
                cell.y,
                cell.width,
                cell,
            );
            if cell.height > 1 {
                let body = Rect::new(cell.x, cell.y + 1, cell.width, cell.height - 1);
                let lines = wrap(vec![missing(e)], body.width, 0, 0);
                put(frame, Paragraph::new(lines), body, cell);
            }
            continue;
        }
        if c.value.is_err() {
            line(frame, head_w(c, cell_w), cell.x, cell.y, cell.width, cell);
            continue;
        }
        line(frame, head_w(c, cell_w), cell.x, cell.y, cell.width, cell);
        if let Some(s) = series.and_then(|s| s.get(c.series)) {
            let g = Rect::new(
                cell.x,
                cell.y + 1,
                cell.width,
                cell.height.saturating_sub(1),
            )
            .intersection(cell);
            let pts = s.window_samples(win.0, win.1, usize::from(g.width) * 2);
            frame.render_widget(
                Graph::new(&pts, GraphColor::Height).with_baseline(th().dim),
                g,
            );
        }
    }
}

/// Barra unificada de VRAM para APUs integradas (`fixed` + `from RAM` numa única barra).
pub(super) fn draw_unified_vram_bar(
    frame: &mut Frame<'_>,
    area: Rect,
    name: &str,
    label_w: Option<u16>,
    dedicated: (u64, u64),
    shared: (u64, u64),
) {
    let (du, dt) = dedicated;
    let (su, st_tot) = shared;
    let total = dt.saturating_add(st_tot);
    let combined: Metric<(u64, u64)> = Ok((du.saturating_add(su), total));
    let value = bar_value(&combined);
    draw_bar_row(
        frame,
        area,
        0,
        name,
        label_w,
        &combined,
        value,
        0,
        |frame, bar| {
            let parts = [(du, th().vram_app), (su, th().vram_browser)];
            frame.render_widget(
                Segmented {
                    parts: &parts,
                    total,
                },
                bar,
            );
        },
    );
}

/// Legenda da barra unificada de VRAM em APUs integradas (`■ fixed ... ■ from RAM ...`).
pub(super) fn unified_vram_legend(
    dedicated: (u64, u64),
    shared: (u64, u64),
    width: u16,
    indent: u16,
) -> Vec<Line<'static>> {
    let (du, dt) = dedicated;
    let (su, st_tot) = shared;
    let spans = vec![
        Span::styled("  ■ ", Style::new().fg(th().vram_app)),
        label("fixed "),
        text(format!("{} / {}", bytes(du), bytes(dt))),
        Span::styled("  ■ ", Style::new().fg(th().vram_browser)),
        label("from RAM "),
        text(format!("{} / {}", bytes(su), bytes(st_tot))),
    ];
    wrap(spans, width, indent, indent)
}

/// Linhas de detalhe da caixa da GPU, separadas entre placa (acima do divisor) e VRAM/shared
/// (abaixo), já quebradas na largura (nada é cortado).
struct GpuDetails {
    game_pid: Option<u32>,
    /// VRAM and shared split by category (empty without the slow reading), computed once for the
    /// legends and the bars.
    vram_parts: Vec<(VramKind, u64)>,
    shared_parts: Vec<(VramKind, u64)>,
    card: Vec<Line<'static>>,
    vram_legend: Vec<Line<'static>>,
    shared_legend: Vec<Line<'static>>,
    phys_spans: Option<Vec<Span<'static>>>,
}

fn gpu_details(st: &State, g: &Gpu, width: u16) -> GpuDetails {
    let slow = st.slow_of(g);
    let slow_err = match st.slow.as_ref().map(|s| &s.gpus) {
        Some(Err(e)) => Some(e),
        _ => None,
    };
    let game_pid = st
        .fps
        .as_ref()
        .and_then(|f| f.game.as_ref().ok())
        .map(|g| g.pid);
    let parts_of = |m: Option<&Metric<VramBreakdown>>| match m {
        Some(Ok(b)) => vram_parts(b, game_pid),
        _ => Vec::new(),
    };
    let vram_parts = parts_of(slow.map(|s| &s.vram));
    let shared_parts = parts_of(slow.map(|s| &s.shared));
    let (vram_leg, shared_leg) = if g.power_is_apu
        && let (Ok(ded), Ok(shr)) = (&g.dedicated, &g.shared)
    {
        (
            unified_vram_legend(*ded, *shr, width, vram_label_w()),
            Vec::new(),
        )
    } else {
        (
            vram_legend_of(slow.map(|s| &s.vram), &vram_parts, width),
            vram_legend_of(slow.map(|s| &s.shared), &shared_parts, width),
        )
    };
    // GPU sem NVML: os campos só dele numa linha, com o motivo (não repetido em cada um).
    let (card_rows, phys_spans): (Vec<Vec<Span<'static>>>, Option<Vec<Span<'static>>>) =
        if let Some(m) = &g.no_nvml {
            (
                vec![vec![
                    label("NVML   "),
                    missing(m),
                    label(" (clocks, temp, power, fans, PCIe, P-state)"),
                ]],
                None,
            )
        } else {
            nvml_rows(g, slow, slow_err, &st.session)
        };
    let card = card_rows
        .into_iter()
        .flat_map(|r| wrap(r, width, 0, 7))
        .collect();
    GpuDetails {
        game_pid,
        vram_parts,
        shared_parts,
        card,
        vram_legend: vram_leg,
        shared_legend: shared_leg,
        phys_spans,
    }
}

/// Linhas de detalhe de uma GPU do NVML (aba Geral): `(placa, phys_vram)`.
fn nvml_rows(
    g: &Gpu,
    slow: Option<&crate::model::GpuSlow>,
    slow_err: Option<&Missing>,
    session: &Session,
) -> (Vec<Vec<Span<'static>>>, Option<Vec<Span<'static>>>) {
    // Máximo da sessão ao lado do valor, como o Tctl e a potência da CPU.
    let max = |m: MinMax| -> Span<'static> {
        m.get().map_or_else(
            || Span::raw(""),
            |(_, hi)| label(&format!(" (max {})", num(hi, 0))),
        )
    };
    // Máximo 0 = o NVML não informa (GPUs móveis): só o atual.
    let clk = |m: &Metric<(u32, u32)>| {
        metric_styled(m, th().accent, |(c, mx)| {
            if *mx > 0 {
                format!("{c}/{mx} MHz")
            } else {
                format!("{c} MHz")
            }
        })
    };
    let slowdown = f64::from(g.temp_slowdown.as_ref().copied().unwrap_or(95));
    fn is_neutral<T>(m: &Metric<T>) -> bool {
        matches!(m, Err(Missing::Neutral(_)))
    }
    let phys = if is_neutral(&g.physical) {
        None
    } else {
        Some(match &g.physical {
            Ok([u, f, r, t]) => vec![
                // O total físico é o mesmo da barra da VRAM: só aparece se diferir.
                col_label("phys", vram_label_w()),
                text(format!("{} ", bytes(*u))),
                label("used"),
                sep(),
                text(format!("{} ", bytes(*f))),
                label("free"),
                sep(),
                text(format!("{} ", bytes(*r))),
                label("reserved"),
                label(&if g.dedicated.as_ref().is_ok_and(|(_, tot)| tot == t) {
                    " (NVML)".to_string()
                } else {
                    format!("  {} total (NVML)", bytes(*t))
                }),
            ],
            Err(e) => vec![col_label("phys", vram_label_w()), missing(e)],
        })
    };
    let throttle_span = match &g.throttle {
        Ok(v) if v.is_empty() => Span::styled(
            tr("none").into_owned(),
            super::throttle_style(v, g.power_is_apu),
        ),
        Ok(v) => Span::styled(
            printable(&tr(&v.join(", "))),
            super::throttle_style(v, g.power_is_apu),
        ),
        Err(e) => missing(e),
    };
    let mut clk_row = vec![
        col_label("clk", GPU_LABEL_W),
        label("gfx "),
        clk(&g.clock_graphics),
        max(session.gfx_clock),
    ];
    if !is_neutral(&g.clock_sm) {
        clk_row.extend([label("  SM "), clk(&g.clock_sm)]);
    }
    clk_row.extend([label("  mem "), clk(&g.clock_mem)]);
    if !is_neutral(&g.clock_video) {
        clk_row.extend([label("  video "), clk(&g.clock_video)]);
    }
    let mut temp_row = vec![
        col_label("temp", GPU_LABEL_W),
        metric_styled(
            &g.temp,
            g.temp
                .as_ref()
                .map_or(th().text, |v| temp_color(f64::from(*v), slowdown)),
            |v| format!("{v} °C"),
        ),
        max(session.gpu_temp),
    ];
    if !is_neutral(&g.temp_slowdown) {
        temp_row.extend([
            Span::raw(" "),
            metric_styled(&g.temp_slowdown, th().label, |v| {
                format!("({} {v} °C)", tr("slowdown"))
            }),
        ]);
    }
    if !is_neutral(&g.temp_margin) {
        temp_row.extend([
            Span::raw(" "),
            metric_styled(&g.temp_margin, th().label, |v| {
                format!("({} {v} °C)", tr("margin"))
            }),
        ]);
    }
    temp_row.extend([
        sep(),
        label("power "),
        metric_styled(&g.power, th().accent, |(p, l)| {
            if *l > 0.0 {
                format!("{}/{} W", num(*p, 0), num(*l, 0))
            } else {
                format!("{} W", num(*p, 0))
            }
        }),
    ]);
    if g.power_is_apu {
        temp_row.push(label(" (APU pkg)"));
    }
    temp_row.push(max(session.gpu_power));
    if !is_neutral(&g.pstate) {
        temp_row.extend([
            sep(),
            metric_styled(&g.pstate, th().title, |v| format!("P{v}")),
        ]);
    }
    temp_row.extend([sep(), label("throttle "), throttle_span]);
    let card = vec![clk_row, temp_row, {
        let mut v = vec![col_label("fans", GPU_LABEL_W)];
        match &g.fans {
            Ok(list) => {
                for (i, f) in list.iter().enumerate() {
                    if i > 0 {
                        v.push(sep());
                    }
                    v.extend([
                        label(&format!("fan{i} ")),
                        faded(metric(&f.percent, |p| format!("{p}%")), f.percent == Ok(0)),
                        Span::raw(" "),
                        metric(&f.rpm, |r| format!("{r} rpm")),
                    ]);
                }
            }
            Err(e) => v.push(missing(e)),
        }
        v.extend([
            bar_sep(),
            label("PCIe "),
            metric_styled(&g.pcie_link, th().accent, |(gen_, w)| {
                format!("Gen{gen_} x{w}")
            }),
        ]);
        if let Some(s) = &slow {
            if !(is_neutral(&s.pcie_tx) && is_neutral(&s.pcie_rx)) {
                v.extend([
                    label("  tx "),
                    metric(&s.pcie_tx, |x| format!("{}/s", bytes(*x))),
                    label("  rx "),
                    metric(&s.pcie_rx, |x| format!("{}/s", bytes(*x))),
                ]);
            }
        } else if let Some(e) = &slow_err {
            v.extend([label("  tx/rx "), missing(e)]);
        }
        v
    }];
    (card, phys)
}

/// Legenda da barra da VRAM por categoria (aba Geral e aba GPU), quebrada em `width`.
pub(in crate::ui) fn vram_legend(
    vram: Option<&Metric<crate::model::VramBreakdown>>,
    game_pid: Option<u32>,
    width: u16,
) -> Vec<Line<'static>> {
    let parts = match vram {
        Some(Ok(v)) => vram_parts(v, game_pid),
        _ => Vec::new(),
    };
    vram_legend_of(vram, &parts, width)
}

/// `vram_legend` from the parts already computed for the bar (`vram_parts`).
fn vram_legend_of(
    vram: Option<&Metric<crate::model::VramBreakdown>>,
    parts: &[(VramKind, u64)],
    width: u16,
) -> Vec<Line<'static>> {
    match vram {
        Some(Ok(_)) => {
            let spans: Vec<Span<'static>> = parts
                .iter()
                .filter(|(_, v)| *v > 0)
                .flat_map(|&(k, v)| {
                    [
                        Span::styled("  ■ ", Style::new().fg(vram_color(k))),
                        label(&format!("{} ", k.label())),
                        text(bytes(v)),
                    ]
                })
                .collect();
            wrap(spans, width, vram_label_w(), vram_label_w())
        }
        Some(Err(e)) => wrap(
            vec![label("by kind "), missing(e)],
            width,
            vram_label_w(),
            vram_label_w(),
        ),
        None => Vec::new(),
    }
}

/// Largura do rótulo das barras da VRAM (VRAM, shared, phys), pelo maior rótulo traduzido: a
/// legenda alinha embaixo da barra em qualquer idioma.
fn vram_label_w() -> u16 {
    col_w(&["VRAM", "shared", "phys"], 7)
}

/// Coluna dos rótulos do cartão da GPU (clk, temp, fans); as linhas seguintes recuam o mesmo.
const GPU_LABEL_W: u16 = 7;

/// Cor de cada categoria da VRAM (próximas às do gputaskman).
fn vram_color(k: VramKind) -> Color {
    match k {
        VramKind::Game => th().game,
        VramKind::App => th().vram_app,
        VramKind::Compositor => th().vram_compositor,
        VramKind::Browser => th().vram_browser,
        VramKind::System => th().vram_system,
        VramKind::Kernel => th().vram_kernel,
        VramKind::Free => th().neutral,
    }
}

/// Partes da barra: o jogo do RTSS sai do "app" e vira a própria categoria.
pub(super) fn vram_parts(b: &VramBreakdown, game_pid: Option<u32>) -> Vec<(VramKind, u64)> {
    let game: u64 = b
        .processes
        .iter()
        .filter(|p| Some(p.pid) == game_pid && p.kind == VramKind::App)
        .map(|p| p.local)
        .sum();
    let mut parts = Vec::with_capacity(b.segments.len() + 1);
    if game > 0 {
        parts.push((VramKind::Game, game));
    }
    for &(k, v) in &b.segments {
        let v = if k == VramKind::App {
            v.saturating_sub(game)
        } else {
            v
        };
        parts.push((k, v));
    }
    parts
}

/// Barra de memória da GPU (`VRAM` ou `shared`) cortada por categoria (`vram_parts`), na linha
/// `row`.
pub(super) fn vram_bar(
    frame: &mut Frame<'_>,
    row: Rect,
    title: &str,
    (b, parts): (&VramBreakdown, &[(VramKind, u64)]),
    metric_val: &Metric<(u64, u64)>,
    value: BarValue,
    min_text_w: u16,
) {
    draw_bar_row(
        frame,
        row,
        0,
        title,
        Some(vram_label_w()),
        metric_val,
        value,
        min_text_w,
        |frame, bar| {
            let colored: Vec<(u64, Color)> = parts
                .iter()
                .filter(|(k, _)| *k != VramKind::Free)
                .map(|&(k, v)| (v, vram_color(k)))
                .collect();
            frame.render_widget(
                Segmented {
                    parts: &colored,
                    total: b.total,
                },
                bar,
            );
        },
    );
}
