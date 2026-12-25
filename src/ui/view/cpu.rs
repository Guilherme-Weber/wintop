//! Caixa da CPU (gráfico total, grade por lógico, termômetro vertical) e memória (barra de RAM
//! segmentada com o jogo destacado, commit, pagefile e pools do kernel).

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::state::{Series, State};
use super::{
    BarValue, TEMP_BAR_W, bar_line, bar_sep, bar_values, boxed, boxed_subject, brief, col_w,
    draw_bar_row, draw_temp_bar, empty_box, faded, label, label_raw, line, metric, metric_styled,
    minmax, missing, put, section_divider_right, sep, temp_colored, text, usage_pct_style,
    v_divider, with_failure, with_window_label, wrap,
};
use crate::fmt::{bytes, num};
use crate::i18n::tr;
use crate::model::{Memory, Metric, Missing};
use crate::ui::theme::th;
use crate::ui::widgets::{Graph, GraphColor, Meter, Segmented};
// --- CPU ---

/// Colunas da grade por lógico, pelo número real de threads.
fn grid_cols(n: usize) -> usize {
    match n {
        0..=4 => 2,
        5..=16 => 4,
        17..=24 => 6,
        _ => 8,
    }
}

/// Largura do gráfico total da CPU (~45%; a grade por lógico fica com o resto).
fn total_width(w: u16) -> u16 {
    (w * 9 / 20).max(16).min(w.saturating_sub(16))
}

/// Caixa da CPU com a memória nas últimas linhas (depois de um divisor).
/// Devolve a largura do gráfico de cada célula por lógico (para a GPU usar a mesma largura nas
/// células das engines quando a grade está visível).
pub(super) fn draw_cpu(frame: &mut Frame<'_>, area: Rect, st: &State) -> Option<u16> {
    let mem_pre = mem_text(st, area.width);
    let mem_rows = mem_pre.as_ref().map_or(2, |t| t.height().saturating_sub(2));
    let Some(Ok(c)) = st.fast.as_ref().map(|f| &f.cpu) else {
        // CPU sem dado: o estado dela em cima, a memória continua embaixo.
        let [top, bottom] =
            Layout::vertical([Constraint::Min(3), Constraint::Length(mem_rows + 2)]).areas(area);
        empty_box(frame, top, "cpu", st.fast.as_ref().map(|f| &f.cpu));
        let block = boxed("memory", "");
        let inner = block.inner(bottom);
        frame.render_widget(block, bottom);
        draw_memory_body(frame, inner, st, mem_pre);
        return None;
    };
    let per_len = c.per_logical.as_ref().map_or(0, Vec::len);
    let sensors = st.fast.as_ref().map(|f| &f.cpu_sensors);
    let cpu_tctl = sensors
        .and_then(|r| r.as_ref().ok())
        .and_then(|s| s.tctl.as_ref().ok().map(|t| (*t, s.limit)));
    let right = match &c.topology {
        Ok(t) => format!("{} cores · {} threads", t.cores, t.logical),
        Err(_) => format!("{per_len} threads"),
    };
    let right_label = with_window_label(st, &crate::i18n::tr(&right));
    let block = with_failure(
        boxed_subject(
            "cpu",
            c.name.as_ref().ok().map(String::as_str),
            &right_label,
        ),
        c.name.as_ref().err(),
    );
    let whole = block.inner(area);
    frame.render_widget(block, area);
    // Memória embaixo, depois de um divisor rotulado (como a VRAM na caixa da GPU).
    let [inner, divider, mem] = Layout::vertical([
        Constraint::Min(4),
        Constraint::Length(1),
        Constraint::Length(mem_rows),
    ])
    .areas(whole);
    let mem_hw = st
        .fast
        .as_ref()
        .and_then(|f| f.memory.as_ref().ok())
        .map_or_default(|m| memory_divider_right(m, divider.width));
    section_divider_right(frame, divider, whole, "memory", &mem_hw);
    draw_memory_body(frame, mem, st, mem_pre);
    // Linhas de sensores e topologia.
    // Clock: média de todos os lógicos e o pico (o lógico mais rápido agora).
    let mut l1 = vec![
        label("speed avg "),
        metric_styled(&c.freq_mhz, th().accent, |v| {
            format!("{} GHz", num(v / 1000.0, 2))
        }),
        label("  peak "),
        metric_styled(&c.freq_per_logical, th().accent, |f| {
            let peak = f.iter().copied().fold(0.0_f64, f64::max);
            format!("{} GHz", num(peak / 1000.0, 2))
        }),
        Span::raw(" "),
        metric_styled(&c.base_mhz, th().label, |m| {
            format!("(base {} GHz)", num(f64::from(*m) / 1000.0, 2))
        }),
    ];
    // Sem o tempo de kernel por lógico a grade mostra só o total: a causa aparece.
    if let Err(e) = &c.kernel_per_logical {
        l1.extend([sep(), label("kernel per core "), missing(e)]);
    }
    match sensors {
        Some(Ok(s)) => {
            l1.extend([
                sep(),
                label(&format!("{} ", s.label)),
                temp_colored(&s.tctl, s.limit),
            ]);
            if let Some((_, hi)) = st.session.tctl.get() {
                l1.push(label(&format!(" (max {})", num(hi, 1))));
            }
            match &s.ccds {
                // Muitas zonas (um sensor por núcleo na Intel): só a mais quente aqui; todas
                // na aba Sensores.
                Ok(list) if list.len() > 2 => {
                    if let Some((n, t)) = list.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
                        l1.extend([
                            sep(),
                            label(&format!("hottest {n} ")),
                            temp_colored(&Ok(*t), s.limit),
                        ]);
                    }
                }
                Ok(list) => {
                    for (n, t) in list {
                        l1.extend([
                            sep(),
                            label(&format!("{n} ")),
                            temp_colored(&Ok(*t), s.limit),
                        ]);
                    }
                }
                Err(e) => l1.extend([sep(), label(&format!("{} ", s.zone)), missing(e)]),
            }
            l1.extend([
                sep(),
                label("power "),
                metric_styled(&s.package_power, th().accent, |v| {
                    format!("{} W", num(*v, 1))
                }),
            ]);
            if let Some((_, hi)) = st.session.cpu_power.get() {
                l1.push(label(&format!(" (max {})", num(hi, 1))));
            }
        }
        Some(Err(e)) => l1.extend([sep(), label("sensors "), missing(e)]),
        None => {}
    }
    let mut l2 = match &c.topology {
        Ok(t) => vec![
            text(format!("{}S · {}C/{}T", t.sockets, t.cores, t.logical)),
            label("  L1 "),
            text(bytes(t.l1)),
            label("  L2 "),
            text(bytes(t.l2)),
            label("  L3 "),
            text(bytes(t.l3)),
        ],
        Err(e) => vec![missing(e)],
    };
    l2.extend([
        sep(),
        label("virt "),
        metric_styled(
            &c.virtualization,
            if c.virtualization == Ok(true) {
                th().ok
            } else {
                th().neutral
            },
            |v| crate::i18n::tr(if *v { "enabled" } else { "disabled" }).into_owned(),
        ),
        bar_sep(),
    ]);
    match &c.counts {
        Ok(n) => l2.extend([
            text(format!("{} ", n.processes)),
            label("proc"),
            sep(),
            text(format!("{} ", n.threads)),
            label("thr"),
            sep(),
            text(format!("{} ", n.handles)),
            label("handles"),
        ]),
        Err(e) => l2.push(missing(e)),
    }
    // Uso e kernel no cabeçalho do gráfico, que é estreito: as causas vêm aqui, inteiras.
    let mut causes = Vec::new();
    for (name, m) in [("usage ", &c.usage), ("kernel ", &c.kernel)] {
        if let Err(e) = m {
            causes.push(vec![label(name), missing(e)]);
        }
    }
    let info_lines: Vec<Line<'static>> = causes
        .into_iter()
        .chain([l1, l2])
        .flat_map(|l| wrap(l, inner.width, 0, 2))
        .collect();
    let [graphs, info] = Layout::vertical([
        Constraint::Min(3),
        Constraint::Length(info_lines.len() as u16),
    ])
    .areas(inner);
    put(frame, Paragraph::new(info_lines), info, info);
    // Termômetro vertical à direita quando há espaço e leitura de Tctl.
    let show_temp = cpu_tctl.is_some() && graphs.width >= 44 && graphs.height >= 4;
    let (graphs_main, temp_area) = if show_temp {
        let [left, t] =
            Layout::horizontal([Constraint::Min(39), Constraint::Length(TEMP_BAR_W)]).areas(graphs);
        (left, Some(t))
    } else {
        (graphs, None)
    };
    if let (Some((t_val, limit)), Some(t_area)) = (cpu_tctl, temp_area) {
        draw_temp_bar(frame, t_area, t_val, limit);
    }
    // Total à esquerda (~45%), divisor vertical fino e grade por lógico no resto.
    let total_w = total_width(graphs_main.width);
    let [total, sep_col, grid] = Layout::horizontal([
        Constraint::Length(total_w.saturating_sub(1)),
        Constraint::Length(2),
        Constraint::Min(8),
    ])
    .areas(graphs_main);
    v_divider(frame, sep_col.x, sep_col.y, sep_col.height, graphs_main);

    // Gráfico total: valor colorido pela carga + kernel + min/max na mesma linha quando couber
    // (libera +1 linha inteira para o gráfico).
    let usage_span = match &c.usage {
        Ok(v) => Span::styled(format!("{}%", num(*v, 0)), usage_pct_style(*v, true)),
        _ => brief(&c.usage, |v| format!("{}%", num(*v, 0))).add_modifier(Modifier::BOLD),
    };
    let mut head = vec![
        usage_span,
        Span::raw(" "),
        label("kern "),
        brief(&c.kernel, |v| format!("{}%", num(*v, 0))),
    ];
    let mm = minmax(st.session.cpu, |v| format!("{}%", num(v, 0)));
    let head_w: usize = head.iter().map(Span::width).sum();
    let mm_w = mm.width();
    let graph_top = if mm_w == 0 {
        1
    } else if head_w + 2 + mm_w <= usize::from(total.width) {
        head.extend([sep(), mm]);
        1
    } else if head_w + 1 + mm_w <= usize::from(total.width) {
        head.extend([Span::raw(" "), mm]);
        1
    } else if total.height >= 3 {
        line(frame, vec![mm], total.x, total.y + 1, total.width, total);
        2
    } else {
        1
    };
    line(frame, head, total.x, total.y, total.width, total);
    let g = Rect::new(
        total.x,
        total.y + graph_top,
        total.width.saturating_sub(1),
        total.height.saturating_sub(graph_top),
    )
    .intersection(total);
    let slots = usize::from(g.width) * 2;
    let cpu_pts = st
        .cpu
        .window_samples(st.prefs.graph_window, st.prefs.interval_ms, slots);
    let kern_pts = st
        .cpu_kernel
        .window_samples(st.prefs.graph_window, st.prefs.interval_ms, slots);
    frame.render_widget(
        Graph::new(&cpu_pts, GraphColor::Height)
            .with_under(&kern_pts)
            .with_baseline(th().dim),
        g,
    );

    match &c.per_logical {
        Ok(per) => draw_core_grid(
            frame,
            grid,
            &st.cores,
            &st.cores_kernel,
            per,
            c.freq_per_logical.as_deref().ok(),
            (st.prefs.graph_window, st.prefs.interval_ms),
        ),
        Err(e) => {
            put(
                frame,
                Paragraph::new(wrap(vec![label("per core "), missing(e)], grid.width, 0, 2)),
                grid,
                grid,
            );
            None
        }
    }
}

/// Grade de gráficos por lógico (4×4 com 16 threads), sempre com todos: se a célula ficar
/// pequena demais para gráfico, vira uma lista compacta de percentuais. Devolve a largura do
/// gráfico de uma célula quando desenhada como grade.
fn draw_core_grid(
    frame: &mut Frame<'_>,
    area: Rect,
    cores: &[Series],
    kernel: &[Series],
    per: &[f64],
    freq: Option<&[f64]>,
    win: (crate::config::GraphWindow, u64),
) -> Option<u16> {
    // Clock de cada lógico ao lado do uso ("C0  90% 4.05 GHz"), se couber.
    let ghz = |i: usize| freq.and_then(|f| f.get(i)).map(|mhz| num(mhz / 1000.0, 2));
    let n = per.len();
    if n == 0 || area.width == 0 || area.height == 0 {
        return None;
    }
    let cols = grid_cols(n);
    let rows = n.div_ceil(cols);
    let cw = area.width / cols as u16;
    let ch = area.height / rows as u16;
    if cw < 9 || ch < 2 {
        // Lista compacta: todos os lógicos, quebrando linha só entre um lógico e outro (cada
        // grupo começa com espaço; uso e clock ficam no mesmo trecho, que nunca é partido).
        // Todos os lógicos sempre aparecem: sem altura para os clocks, só o uso (média e pico
        // continuam na linha de velocidade).
        let list = |clocks: bool, gap: &str, k: usize| {
            let mut spans: Vec<Span<'static>> = per
                .iter()
                .take(k)
                .enumerate()
                .flat_map(|(i, v)| {
                    // Sem preenchimento à esquerda: um espaço no começo abriria outro grupo.
                    let pct = format!("{}%", num(*v, 0));
                    let g = if clocks { ghz(i) } else { None };
                    [
                        label_raw(format!("{gap}C{i} ")),
                        text(match g {
                            Some(g) => format!("{pct} {g} GHz"),
                            None => pct,
                        }),
                    ]
                })
                .collect();
            if k < per.len() {
                spans.push(label(&format!(" +{} more (z)", per.len() - k)));
            }
            wrap(spans, area.width, 0, 0)
        };
        let n = per.len();
        let fits = |l: &Vec<Line<'static>>| l.len() <= usize::from(area.height);
        let mut lines = list(true, "  ", n);
        if !fits(&lines) {
            lines = list(false, "  ", n);
        }
        if !fits(&lines) {
            lines = list(false, " ", n);
        }
        // Nem assim: os que couberem e quantos ficaram de fora (a tecla z amplia a caixa).
        // Binary search for the largest count that fits (`n` does not; 0 is the floor).
        if !fits(&lines) {
            let (mut lo, mut hi) = (0, n);
            while lo + 1 < hi {
                let mid = (lo + hi) / 2;
                if fits(&list(false, " ", mid)) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            lines = list(false, " ", lo);
        }
        put(frame, Paragraph::new(lines), area, area);
        return None;
    }
    // A sobra da divisão (linhas e colunas) vai para as primeiras fileiras e colunas: a grade
    // ocupa a área inteira, sem faixa vazia embaixo.
    let (extra_h, extra_w) = (area.height % rows as u16, area.width % cols as u16);
    let at = |k: u16, size: u16, extra: u16| k * size + k.min(extra);
    let narrowest = cw.saturating_sub(1);
    // The clock shares the line with the usage ("C12 100% 4.05 GHz"), with the longest unit that
    // fits the narrowest cell and the widest id, so the whole grid looks the same. Only a cell
    // too narrow even for "4.05G" puts it on a second line.
    let id_w = 2 + (n - 1).checked_ilog10().unwrap_or(0) as usize;
    let clock_unit = [" GHz", "GHz", "G"]
        .into_iter()
        .find(|u| id_w + " 100% 4.05".len() + u.len() <= usize::from(narrowest));
    // Scratch for fixed graph windows, reused by every cell.
    let (mut pts_buf, mut k_buf) = (Vec::new(), Vec::new());
    for (i, v) in per.iter().enumerate() {
        let (c, r) = ((i % cols) as u16, (i / cols) as u16);
        let (x, y) = (at(c, cw, extra_w), at(r, ch, extra_h));
        let (w, h) = (cw + u16::from(c < extra_w), ch + u16::from(r < extra_h));
        let cell = Rect::new(area.x + x, area.y + y, w.saturating_sub(1), h).intersection(area);
        let cw_us = usize::from(cell.width);
        let pct_str = format!("{}%", num(*v, 0));
        let pct_len = pct_str.len();
        let pct_span = faded(Span::styled(pct_str, usage_pct_style(*v, false)), *v < 0.5);
        let mut graph_top = 1;
        let inline_clk = ghz(i).and_then(|g| {
            if let Some(unit) = clock_unit {
                Some(format!(" {g}{unit}"))
            } else {
                if cell.height >= 3 {
                    line(
                        frame,
                        vec![label_raw(format!("{g} GHz"))],
                        cell.x,
                        cell.y + 1,
                        cell.width,
                        cell,
                    );
                    graph_top = 2;
                }
                None
            }
        });
        let right_w = pct_len + inline_clk.as_ref().map_or(0, String::len);
        let id_len = 2 + i.checked_ilog10().unwrap_or(0) as usize;
        let pad = cw_us.saturating_sub(id_len + right_w).max(1);
        let mut head = vec![label_raw(format!("C{i}{:pad$}", "")), pct_span];
        if let Some(clk) = inline_clk {
            head.push(label_raw(clk));
        }
        line(frame, head, cell.x, cell.y, cell.width, cell);
        if let Some(s) = cores.get(i) {
            let g = Rect::new(
                cell.x,
                cell.y + graph_top,
                cell.width,
                cell.height.saturating_sub(graph_top),
            )
            .intersection(cell);
            let slots = usize::from(g.width) * 2;
            let pts = s.window_samples_into(win.0, win.1, slots, &mut pts_buf);
            let mut graph = Graph::new(pts, GraphColor::Height).with_baseline(th().dim);
            if let Some(k) = kernel.get(i) {
                graph = graph.with_under(k.window_samples_into(win.0, win.1, slots, &mut k_buf));
            }
            frame.render_widget(graph, g);
        }
    }
    Some(narrowest)
}

// --- Memória ---

/// Linhas de texto da caixa de memória, já quebradas na largura.
struct MemText {
    /// RAM split for the bar, computed once with the legend.
    parts: Option<RamParts>,
    legend: Vec<Line<'static>>,
    session: Vec<Line<'static>>,
    pools: Vec<Line<'static>>,
    alerts: Vec<Line<'static>>,
}

impl MemText {
    /// Altura da caixa: RAM, legenda, commit, sessão, pagefile, pools, alertas e as bordas.
    fn height(&self) -> u16 {
        (3 + self.legend.len() + self.session.len() + self.pools.len() + self.alerts.len() + 2)
            as u16
    }
}

/// Largura da coluna de rótulos das barras de memória (RAM, commit, pagefile), pelo maior rótulo
/// traduzido: a legenda e as barras alinham embaixo uma da outra em qualquer idioma.
fn ram_label_w() -> u16 {
    col_w(&["RAM", "commit", "pagefile"], 9)
}

/// Resumo de hardware de RAM para o lado direito do divisor `── memory ──`.
fn memory_divider_right(m: &Memory, width: u16) -> String {
    let mut base = Vec::new();
    if let Ok(hw) = &m.hardware {
        base.push(hw.kind.to_string());
        if let Some(spd) = hw.speed_mt {
            base.push(format!("{spd} MT/s"));
        }
        let slots = match hw.form_factor {
            Some(ff) => format!("{}/{} {ff}", hw.slots_used, hw.slots_total),
            None => format!("{}/{}", hw.slots_used, hw.slots_total),
        };
        base.push(slots);
    }
    let summary = base.join(" · ");
    // Reserva espaço para "── memory ────  ──" (16 colunas no mínimo).
    let room = usize::from(width.saturating_sub(18));
    if !summary.is_empty() && Span::raw(summary.as_str()).width() <= room {
        return summary;
    }
    String::new()
}

/// RAM privada (Private Working Set) do jogo em foco, quando a thread lenta leu o mesmo PID.
fn game_ram_bytes(st: &State) -> Option<u64> {
    let game_pid = st
        .fps
        .as_ref()
        .and_then(|f| f.game.as_ref().ok())
        .map(|g| g.pid)?;
    let (pid, bytes) = st.slow.as_ref()?.game_ram?;
    (pid == game_pid && bytes > 0).then_some(bytes)
}

/// Memória de GPU integrada (APU): `(compartilhada na RAM do sistema, fixa reservada)`.
/// Retorna `None` quando não há GPU integrada (ex.: só dGPU), preservando o layout padrão.
fn apu_gpu_ram(st: &State) -> Option<(u64, u64)> {
    let gpus = st.fast.as_ref()?.gpus.as_ref().ok()?;
    let mut shared = 0u64;
    let mut fixed = 0u64;
    let mut any = false;
    for g in gpus.iter().filter(|g| g.power_is_apu) {
        any = true;
        if let Ok((su, _)) = g.shared {
            shared = shared.saturating_add(su);
        }
        if let Ok((_, dt)) = g.dedicated {
            fixed = fixed.saturating_add(dt);
        }
    }
    (any && (shared > 0 || fixed > 0)).then_some((shared, fixed))
}

/// Partes da RAM como o Task Manager (com jogo, GPU integrada e compressão separados do "in use").
struct RamParts {
    game: u64,
    /// RAM do sistema usada pela GPU integrada (`\GPU Adapter Memory(*)\Shared Usage`).
    gpu: u64,
    /// VRAM fixa reservada no boot (fora de `total`, informada na legenda da GPU).
    gpu_fixed: u64,
    in_use: u64,
    compressed: u64,
    uncompressed: u64,
    modified: u64,
    standby: u64,
    free: u64,
    total: u64,
}

fn ram_parts(m: &Memory, game_ram: Option<u64>, gpu_ram: Option<(u64, u64)>) -> Option<RamParts> {
    let (used, total, standby, modified) = (
        *m.used.as_ref().ok()?,
        *m.total.as_ref().ok()?,
        *m.standby.as_ref().ok()?,
        *m.modified.as_ref().ok()?,
    );
    // Em uso = usado - modificada; o jogo, a GPU integrada e a compressão saem do "in use".
    let active = used.saturating_sub(modified);
    let game = game_ram.unwrap_or(0).min(active);
    let rem = active.saturating_sub(game);
    let (gpu_shared, gpu_fixed) = gpu_ram.unwrap_or((0, 0));
    let gpu = gpu_shared.min(rem);
    let rem = rem.saturating_sub(gpu);
    let (compressed, uncompressed) = match &m.compressed {
        Ok(c) => (c.compressed.min(rem), c.uncompressed),
        Err(_) => (0, 0),
    };
    let in_use = rem.saturating_sub(compressed);
    let free = total.saturating_sub(used).saturating_sub(standby);
    Some(RamParts {
        game,
        gpu,
        gpu_fixed,
        in_use,
        compressed,
        uncompressed,
        modified,
        standby,
        free,
        total,
    })
}

fn mem_text(st: &State, width: u16) -> Option<MemText> {
    let m = st.fast.as_ref()?.memory.as_ref().ok()?;
    let inner = width.saturating_sub(2);
    let parts = ram_parts(m, game_ram_bytes(st), apu_gpu_ram(st));
    let legend = match &parts {
        Some(p) => {
            let push_item =
                |spans: &mut Vec<Span<'static>>, name: &str, v: u64, c: ratatui::style::Color| {
                    spans.extend([
                        Span::styled("  ■ ", Style::new().fg(c)),
                        label(&format!("{name} ")),
                        text(bytes(v)),
                    ]);
                };
            // Always keep active memory (`game`, `GPU`, `in use`, `compressed`) on line 1 and
            // cached/free memory (`modified`, `standby`, `free`) on line 2 so `free` never bounces
            // between 1 and 2 lines when a game opens or numbers change width.
            let mut active_spans = Vec::with_capacity(16);
            if p.game > 0 {
                push_item(&mut active_spans, "game", p.game, th().game);
            }
            if p.gpu > 0 || p.gpu_fixed > 0 {
                active_spans.extend([
                    Span::styled("  ■ ", Style::new().fg(th().vram_browser)),
                    label("GPU "),
                    text(bytes(p.gpu)),
                ]);
                if p.gpu_fixed > 0 {
                    active_spans.push(Span::styled(
                        format!(" (+{} {})", bytes(p.gpu_fixed), tr("reserved")),
                        Style::new().fg(th().label),
                    ));
                }
            }
            push_item(&mut active_spans, "in use", p.in_use, th().ram_in_use);
            if p.compressed > 0 {
                if p.uncompressed > p.compressed {
                    active_spans.extend([
                        Span::styled("  ■ ", Style::new().fg(th().ram_compressed)),
                        label("compressed "),
                        text(format!("{} ", bytes(p.compressed))),
                        Span::styled(
                            format!("({} {})", bytes(p.uncompressed), tr("raw")),
                            Style::new().fg(th().label),
                        ),
                    ]);
                } else {
                    push_item(
                        &mut active_spans,
                        "compressed",
                        p.compressed,
                        th().ram_compressed,
                    );
                }
            }
            let mut pool_spans = Vec::with_capacity(12);
            push_item(&mut pool_spans, "modified", p.modified, th().ram_modified);
            push_item(&mut pool_spans, "standby", p.standby, th().ram_standby);
            push_item(&mut pool_spans, "free", p.free, th().neutral);
            let mut lines = wrap(active_spans, inner, ram_label_w(), ram_label_w());
            lines.extend(wrap(pool_spans, inner, ram_label_w(), ram_label_w()));
            lines
        }
        None => match m.standby.as_ref().err().or(m.modified.as_ref().err()) {
            Some(e) => wrap(
                vec![label("cache "), missing(e)],
                inner,
                ram_label_w(),
                ram_label_w(),
            ),
            None => wrap(
                vec![
                    Span::styled("  ■ ", Style::new().fg(th().ram_modified)),
                    label("modified "),
                    metric(&m.modified, |v| bytes(*v)),
                    Span::styled("  ■ ", Style::new().fg(th().ram_standby)),
                    label("standby "),
                    metric(&m.standby, |v| bytes(*v)),
                ],
                inner,
                ram_label_w(),
                ram_label_w(),
            ),
        },
    };
    let gb = |v: f64| bytes(v as u64);
    let mut s_spans = vec![
        label("session RAM "),
        minmax(st.session.ram, gb),
        label("   commit "),
        minmax(st.session.commit, gb),
    ];
    match &m.commit_peak {
        Ok(pk) if *pk > 0 => {
            s_spans.extend([label("  boot peak "), text(bytes(*pk))]);
        }
        Ok(_) => {}
        Err(e) => s_spans.extend([label("  boot peak "), missing(e)]),
    }
    let session = wrap(s_spans, inner, 0, 8);

    let mut p_spans = vec![
        label("kernel pools"),
        label("   paged "),
        metric(&m.paged_pool, |v| bytes(*v)),
        label("   non-paged "),
        metric(&m.nonpaged_pool, |v| bytes(*v)),
        bar_sep(),
        label("paging "),
    ];
    match &m.paging {
        Ok((pin, pout)) => {
            let rate_span = |v: f64| faded(text(format!("{}/s", num(v, 0))), v < 0.5);
            p_spans.extend([
                label("in "),
                rate_span(*pin),
                label("  out "),
                rate_span(*pout),
            ]);
        }
        Err(e) => p_spans.push(missing(e)),
    }
    let pools = wrap(p_spans, inner, 0, 8);

    // Alertas e falhas de fontes auxiliares da memória (zero linhas quando tudo está bem).
    let mut alerts = Vec::new();
    if let Ok(bad) = m.bad_pages
        && bad > 0
    {
        alerts.extend(wrap(
            vec![Span::styled(
                format!(
                    "! {}: {bad} ({})",
                    tr("bad RAM pages"),
                    tr("hardware fault")
                ),
                Style::new().fg(th().fail).add_modifier(Modifier::BOLD),
            )],
            inner,
            0,
            2,
        ));
    }
    for (name, err) in [
        ("compressed ", m.compressed.as_ref().err()),
        ("hardware ", m.hardware.as_ref().err()),
        ("hardware reserved ", m.hardware_reserved.as_ref().err()),
        ("bad pages ", m.bad_pages.as_ref().err()),
    ] {
        if let Some(e @ Missing::Fail(_)) = err {
            alerts.extend(wrap(vec![label(name), missing(e)], inner, 0, 2));
        }
    }

    Some(MemText {
        parts,
        legend,
        session,
        pools,
        alerts,
    })
}

/// Memória no rodapé da caixa da CPU (como a VRAM na da GPU), em `inner` (sem moldura).
fn draw_memory_body(frame: &mut Frame<'_>, inner: Rect, st: &State, mem_pre: Option<MemText>) {
    let mem = st.fast.as_ref().map(|f| &f.memory);
    let (Some(Ok(m)), Some(t)) = (mem, mem_pre) else {
        // Sem a memória: o estado (espera ou a falha com a causa) no lugar dela.
        let msg = match mem {
            Some(Err(e)) => vec![label("memory "), missing(e)],
            _ => vec![label("memory: waiting for the first collection")],
        };
        put(
            frame,
            Paragraph::new(wrap(msg, inner.width, 0, 2)),
            inner,
            inner,
        );
        return;
    };
    let ram = m.used.clone().and_then(|u| Ok((u, m.total.clone()?)));
    let ([ram_v, commit_v, page_v], min_text_w) = bar_values([&ram, &m.commit, &m.pagefile_usage]);
    ram_bar(frame, inner, t.parts.as_ref(), &ram, ram_v, min_text_w);
    let mut y = 1u16;
    let lines = |frame: &mut Frame<'_>, ls: Vec<Line<'static>>, y: &mut u16| {
        for l in ls {
            put(
                frame,
                Paragraph::new(l),
                Rect::new(inner.x, inner.y + *y, inner.width, 1),
                inner,
            );
            *y += 1;
        }
    };
    lines(frame, t.legend, &mut y);
    let lw = Some(ram_label_w());
    bar_line(
        frame, inner, y, "commit", lw, &m.commit, commit_v, min_text_w,
    );
    y += 1;
    lines(frame, t.session, &mut y);
    bar_line(
        frame,
        inner,
        y,
        "pagefile",
        lw,
        &m.pagefile_usage,
        page_v,
        min_text_w,
    );
    y += 1;
    lines(frame, t.pools, &mut y);
    lines(frame, t.alerts, &mut y);
}

/// Barra da RAM (linha 0): cortada como o Task Manager (com jogo e compressão destacados), ou só
/// o usado sem a divisão do cache.
fn ram_bar(
    frame: &mut Frame<'_>,
    area: Rect,
    ram_parts: Option<&RamParts>,
    ram: &Metric<(u64, u64)>,
    value: BarValue,
    min_text_w: u16,
) {
    draw_bar_row(
        frame,
        area,
        0,
        "RAM",
        Some(ram_label_w()),
        ram,
        value,
        min_text_w,
        |frame, bar| match (ram_parts, ram) {
            (Some(p), _) => {
                let mut parts = Vec::with_capacity(6);
                if p.game > 0 {
                    parts.push((p.game, th().game));
                }
                if p.gpu > 0 {
                    parts.push((p.gpu, th().vram_browser));
                }
                parts.push((p.in_use, th().ram_in_use));
                if p.compressed > 0 {
                    parts.push((p.compressed, th().ram_compressed));
                }
                parts.extend([
                    (p.modified, th().ram_modified),
                    (p.standby, th().ram_standby),
                ]);
                frame.render_widget(
                    Segmented {
                        parts: &parts,
                        total: p.total,
                    },
                    bar,
                );
            }
            (None, Ok((u, t))) => {
                let v = if *t > 0 { *u as f64 / *t as f64 } else { 0.0 };
                frame.render_widget(Meter { value: v }, bar);
            }
            (None, Err(_)) => {}
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::GraphWindow;
    use ratatui::{Terminal, backend::TestBackend};

    /// Rows of a 16-thread grid (all at 100%, 4.05 GHz) drawn in cells `cell` columns wide.
    fn grid_rows(cell: u16) -> Vec<String> {
        let (w, h) = (cell * 4, 16);
        let mut t = Terminal::new(TestBackend::new(w, h)).expect("test terminal");
        t.draw(|f| {
            draw_core_grid(
                f,
                f.area(),
                &[],
                &[],
                &[100.0; 16],
                Some(&[4050.0; 16]),
                (GraphWindow::Auto, 1000),
            );
        })
        .expect("draw");
        let b = t.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| b[(x, y)].symbol()).collect())
            .collect()
    }

    /// The clock sits on the usage line with the longest unit that fits, never cut; only a cell
    /// with no room for the shortest one uses a second line.
    #[test]
    fn core_clock_shares_the_usage_line() {
        for (cell, last) in [
            (18, "C15 100% 4.05 GHz"),
            (17, "C15 100% 4.05GHz"),
            (16, "C15  100% 4.05G"),
            (15, "C15 100% 4.05G"),
        ] {
            let rows = grid_rows(cell);
            assert!(rows[12].trim_end().ends_with(last), "{cell}: {}", rows[12]);
            assert!(rows[13].trim().is_empty(), "{cell}: {}", rows[13]);
        }
        let rows = grid_rows(14);
        assert!(
            rows[12].trim_end().ends_with("C15      100%"),
            "{}",
            rows[12]
        );
        assert!(rows[13].trim_end().ends_with("4.05 GHz"), "{}", rows[13]);
    }
}
