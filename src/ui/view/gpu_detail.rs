//! Docked bottom GPU Process Detail drawer (`Enter` on the GPU tab).
//!
//! Opens with **zero process handles** (ADR 0004): displays live WDDM engines, local VRAM share
//! (with Sixel/Braille proportional `Meter` bar), Shared & Paged VRAM, kernel image path
//! (`SystemProcessIdInformation`), associated process CPU % / RAM / user account, and live
//! Sixel/Braille mini-graphs for GPU % and local VRAM.
//!
//! GPU runtime module inspection (`D3D12`, `D3D11`, `Vulkan`, `OpenGL`, `CUDA`, `DirectML`,
//! `ONNX`) remains strictly **on demand** (`r` key or clicking `[r] read runtimes`) and continues
//! to refuse the active game and every RTSS-hooked process.

use std::collections::{HashMap, VecDeque};

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::proc_detail::{
    DetailPath, SIDE_BY_SIDE_MIN_W, draw_right_graph, drawer_block, split_drawer_panes,
};
use super::state::{GpuDetailHit, RuntimeStatus};
use super::table::pct_cell;
use super::{label, line, missing, text};
use crate::collect::proc_ctl::ProcTarget;
use crate::fmt::{bytes, num};
use crate::i18n::tr;
use crate::model::{GpuProc, Proc};
use crate::ui::theme::th;
use crate::ui::widgets::{Graph, GraphColor, Meter};
use crate::win::printable;

/// Maximum samples kept in the per-process GPU % / VRAM mini-graphs while the drawer is open.
const MINI_HISTORY: usize = 120;

/// Peak engine utilization across all WDDM engines for a single GPU process (0..=100).
pub(super) fn busiest_proc_gpu(p: &GpuProc) -> Option<f64> {
    p.engines
        .as_ref()
        .ok()
        .map(|list| list.iter().map(|(_, v)| *v).fold(0.0, f64::max))
}

/// Docked bottom drawer state for a pinned GPU process (`Enter` on the GPU tab).
#[derive(Clone, Debug, PartialEq)]
pub struct GpuDetailUi {
    pub target: ProcTarget,
    pub snap: GpuProc,
    pub proc_snap: Option<Proc>,
    pub category: &'static str,
    pub vram_total: Option<u64>,
    pub path: DetailPath,
    pub gpu_hist: VecDeque<f64>,
    pub vram_hist: VecDeque<f64>,
    pub exited: bool,
}

impl GpuDetailUi {
    pub fn new(
        snap: GpuProc,
        proc_snap: Option<Proc>,
        category: &'static str,
        vram_total: Option<u64>,
    ) -> Self {
        let target = ProcTarget {
            pid: snap.pid,
            name: snap.name.clone(),
            create: proc_snap.as_ref().map_or(0, |p| p.create),
        };
        let mut gpu_hist = VecDeque::with_capacity(MINI_HISTORY);
        let mut vram_hist = VecDeque::with_capacity(MINI_HISTORY);
        gpu_hist.push_back(busiest_proc_gpu(&snap).unwrap_or(0.0));
        vram_hist.push_back(snap.local as f64);
        Self {
            target,
            snap,
            proc_snap,
            category,
            vram_total,
            path: DetailPath::Loading,
            gpu_hist,
            vram_hist,
            exited: false,
        }
    }

    /// Updates live GPU engines, VRAM, associated process counters, and mini-graph series.
    pub fn update_from(
        &mut self,
        gpu_procs: &[GpuProc],
        procs: Option<&[Proc]>,
        category: Option<&'static str>,
        vram_total: Option<u64>,
    ) {
        if let Some(gp) = gpu_procs
            .iter()
            .find(|p| p.pid == self.target.pid && p.name == self.target.name)
        {
            self.exited = false;
            self.snap = gp.clone();
            if let Some(cat) = category {
                self.category = cat;
            }
            if vram_total.is_some() {
                self.vram_total = vram_total;
            }
            if let Some(list) = procs {
                self.proc_snap = list
                    .iter()
                    .find(|p| {
                        p.pid == self.target.pid
                            && (self.target.create == 0 || p.create == self.target.create)
                    })
                    .cloned();
                if self.target.create == 0
                    && let Some(p) = &self.proc_snap
                {
                    self.target.create = p.create;
                }
            }
            if self.gpu_hist.len() == MINI_HISTORY {
                self.gpu_hist.pop_front();
            }
            self.gpu_hist.push_back(busiest_proc_gpu(gp).unwrap_or(0.0));
            self.gpu_hist.make_contiguous();
            if self.vram_hist.len() == MINI_HISTORY {
                self.vram_hist.pop_front();
            }
            self.vram_hist.push_back(gp.local as f64);
            self.vram_hist.make_contiguous();
        } else {
            self.exited = true;
        }
    }
}

/// Desired outer height (including top/bottom borders) of the docked bottom GPU Process Detail
/// drawer, leaving enough vertical room for the top GPU header and table.
pub(super) fn drawer_height(avail_w: u16, avail_h: u16) -> u16 {
    let side_by_side = avail_w.saturating_sub(2) >= SIDE_BY_SIDE_MIN_W;
    // Side-by-side: Path, VRAM + Meter, Shared/Paged, Engines, Process, Runtimes + footer = 7
    // inner -> 9 outer (two 3-row stacked graphs on the right, zero wasted rows).
    // Stacked narrow fallback: 8 inner -> 10 outer.
    let desired: u16 = if side_by_side { 9 } else { 10 };
    let min_top = if avail_h >= 18 { 8 } else { 6 };
    let max_drawer = avail_h.saturating_sub(min_top).max(6);
    desired.min(max_drawer).min(avail_h)
}

fn truncate_cells(s: &str, max_w: usize) -> String {
    if Span::raw(s).width() <= max_w {
        return s.to_string();
    }
    if max_w <= 1 {
        return "…".into();
    }
    let mut out = String::new();
    let mut w = 0usize;
    for ch in s.chars() {
        let mut buf = [0u8; 4];
        let cw = Span::raw(&*ch.encode_utf8(&mut buf)).width();
        if w + cw + 1 > max_w {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

fn key_span(k: &str) -> Span<'static> {
    Span::styled(
        tr(k).into_owned(),
        Style::new().fg(th().title).add_modifier(Modifier::BOLD),
    )
}

fn row_label(name: &str, width: usize) -> Span<'static> {
    let t = tr(name);
    let pad = width.saturating_sub(Span::raw(t.as_ref()).width());
    Span::styled(format!(" {t}{:pad$} ", ""), Style::new().fg(th().label))
}

/// Draws the docked bottom GPU Process Detail drawer and returns clickable `[× close]`,
/// `[o] open`, and `[r] read runtimes` regions.
pub(super) fn draw_gpu_detail_drawer(
    frame: &mut Frame<'_>,
    area: Rect,
    ui: &GpuDetailUi,
    runtimes: &HashMap<u32, (String, RuntimeStatus)>,
) -> Option<GpuDetailHit> {
    if area.width < 36 || area.height < 6 {
        return None;
    }
    let cat = tr(ui.category);
    let subject = if ui.exited {
        format!(
            "{} {} · {cat} ({})",
            ui.target.pid,
            printable(&ui.target.name),
            tr("exited")
        )
    } else {
        format!("{} {} · {cat}", ui.target.pid, printable(&ui.target.name))
    };
    let (block, close_btn) = drawer_block("GPU Process", &subject, area);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 4 || inner.width < 30 {
        return Some(GpuDetailHit {
            close_btn,
            open_btn: None,
            runtimes_btn: None,
        });
    }

    let footer_y = inner.bottom().saturating_sub(1);
    let content_h = footer_y.saturating_sub(inner.y);
    let (left, right_graphs) = split_drawer_panes(frame, inner, content_h);

    let lbl_w = ["Path", "VRAM", "Engines", "Process", "Runtimes"]
        .iter()
        .map(|k| Span::raw(tr(k).into_owned()).width())
        .max()
        .unwrap_or(8)
        + 1;
    let prefix_w = lbl_w + 2;
    let val_max = usize::from(left.width).saturating_sub(prefix_w + 1);

    let mut y = left.y;
    let mut open_btn = None;
    let mut runtimes_btn = None;

    // 1. Path + [o] open
    if y < left.bottom() {
        let btn_txt = format!("[o] {}", tr("open"));
        let btn_w = Span::raw(btn_txt.as_str()).width();
        let avail = val_max.saturating_sub(btn_w + 2);
        let (path_span, path_w) = match &ui.path {
            DetailPath::Loading => {
                let s = format!("({})", tr("reading..."));
                let w = Span::raw(s.as_str()).width();
                (Span::styled(s, Style::new().fg(th().neutral)), w)
            }
            DetailPath::Ready(Ok(p)) => {
                let shown = truncate_cells(&printable(p), avail);
                let w = Span::raw(shown.as_str()).width();
                (text(shown), w)
            }
            DetailPath::Ready(Err(e)) => {
                let shown = truncate_cells(&printable(&tr(e)), avail);
                let w = Span::raw(shown.as_str()).width();
                (Span::styled(shown, Style::new().fg(th().neutral)), w)
            }
        };
        let mut spans = vec![row_label("Path", lbl_w), path_span];
        if left.width as usize > prefix_w + path_w + btn_w + 2 {
            let gap = usize::from(left.width).saturating_sub(prefix_w + path_w + btn_w + 1);
            spans.push(Span::raw(" ".repeat(gap)));
            let bx = left.x + (prefix_w + path_w + gap) as u16;
            open_btn = Some(Rect::new(bx, y, btn_w as u16, 1).intersection(left));
            spans.push(Span::styled(
                btn_txt,
                Style::new().fg(th().accent).add_modifier(Modifier::BOLD),
            ));
        }
        line(frame, spans, left.x, y, left.width, left);
        y += 1;
    }

    // 2. VRAM local / total (%) + Sixel/Braille Meter (+ Shared / Paged on indented row in
    // side-by-side mode so the Meter bar stays generously wide).
    if y < left.bottom() {
        let local_str = bytes(ui.snap.local);
        let shared_str = bytes(ui.snap.non_local);
        let paged_str = bytes(ui.snap.paged());
        let (left_val, ratio) = match ui.vram_total.filter(|&t| t > 0) {
            Some(total) => {
                let pct = (ui.snap.local as f64 / total as f64).clamp(0.0, 1.0);
                (
                    format!("{local_str} / {} ({}%)", bytes(total), num(pct * 100.0, 1)),
                    Some(pct),
                )
            }
            None => (local_str, None),
        };
        let left_spans = vec![row_label("VRAM", lbl_w), text(left_val)];
        let left_w: usize = left_spans.iter().map(Span::width).sum();
        if right_graphs.is_some() {
            let avail_bar = usize::from(left.width).saturating_sub(left_w + 3);
            if let Some(pct) = ratio
                && avail_bar >= 8
            {
                let bar_w = avail_bar.min(34) as u16;
                line(frame, left_spans, left.x, y, left_w as u16, left);
                let bar_x = left.x + left_w as u16 + 2;
                let bar_rect = Rect::new(bar_x, y, bar_w, 1).intersection(left);
                frame.render_widget(Meter { value: pct }, bar_rect);
            } else {
                line(frame, left_spans, left.x, y, left.width, left);
            }
            y += 1;
            if y < left.bottom() {
                let sub = vec![
                    Span::raw(" ".repeat(prefix_w)),
                    label("Shared"),
                    Span::raw(" "),
                    text(shared_str),
                    Span::raw("   "),
                    label("Paged"),
                    Span::raw(" "),
                    text(paged_str),
                ];
                line(frame, sub, left.x, y, left.width, left);
                y += 1;
            }
        } else {
            let right_spans = vec![
                Span::raw("  "),
                label("Shared"),
                Span::raw(" "),
                text(shared_str),
                Span::raw("   "),
                label("Paged"),
                Span::raw(" "),
                text(paged_str),
            ];
            let right_w: usize = right_spans.iter().map(Span::width).sum();
            let avail_bar = usize::from(left.width).saturating_sub(left_w + right_w + 3);
            if let Some(pct) = ratio
                && avail_bar >= 8
            {
                let bar_w = avail_bar.min(30) as u16;
                line(frame, left_spans, left.x, y, left_w as u16, left);
                let bar_x = left.x + left_w as u16 + 2;
                let bar_rect = Rect::new(bar_x, y, bar_w, 1).intersection(left);
                frame.render_widget(Meter { value: pct }, bar_rect);
                let rx = bar_x + bar_w;
                line(
                    frame,
                    right_spans,
                    rx,
                    y,
                    left.right().saturating_sub(rx),
                    left,
                );
            } else {
                let mut spans = left_spans;
                spans.extend(right_spans);
                line(frame, spans, left.x, y, left.width, left);
            }
            y += 1;
        }
    }

    // 3. Engines — all WDDM engines reported for this process, sorted descending by utilization.
    if y < left.bottom() {
        let mut spans = vec![row_label("Engines", lbl_w)];
        match &ui.snap.engines {
            Ok(list) if !list.is_empty() => {
                let mut sorted: Vec<(&str, f64)> =
                    list.iter().map(|(k, v)| (k.as_str(), *v)).collect();
                sorted.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
                let mut used = 0usize;
                for (i, (k, v)) in sorted.into_iter().enumerate() {
                    let sep = if i == 0 { "" } else { " · " };
                    let (pct_txt, pct_style) = pct_cell(v);
                    let chunk_w =
                        sep.len() + Span::raw(printable(k)).width() + 1 + pct_txt.len() + 1;
                    if used > 0 && used + chunk_w > val_max {
                        spans.push(Span::styled("…", Style::new().fg(th().label)));
                        break;
                    }
                    if !sep.is_empty() {
                        spans.push(Span::styled(sep, Style::new().fg(th().label)));
                    }
                    spans.push(Span::styled(
                        format!("{} ", printable(k)),
                        Style::new().fg(if v >= 0.05 { th().text } else { th().label }),
                    ));
                    spans.push(Span::styled(format!("{pct_txt}%"), pct_style));
                    used += chunk_w;
                }
            }
            Ok(_) => spans.push(Span::styled(
                tr("idle").into_owned(),
                Style::new().fg(th().neutral),
            )),
            Err(e) => spans.push(missing(e)),
        }
        line(frame, spans, left.x, y, left.width, left);
        y += 1;
    }

    // 4. Process — User, CPU %, RAM, Threads, Handles (from slow process snapshot)
    if y < left.bottom() {
        let mut spans = vec![row_label("Process", lbl_w)];
        if let Some(p) = &ui.proc_snap {
            let user_str = p.user.as_deref().map_or_else(|| "-".to_string(), printable);
            spans.extend([
                label("User"),
                Span::raw(" "),
                text(user_str),
                Span::raw("  "),
                label("CPU"),
                Span::raw(" "),
                Span::styled(
                    format!("{}%", num(p.cpu, 1)),
                    super::usage_pct_style(p.cpu, false),
                ),
                Span::raw("  "),
                label("RAM"),
                Span::raw(" "),
                text(bytes(p.mem)),
                Span::raw("  "),
                label("Threads"),
                Span::raw(" "),
                text(p.threads.to_string()),
                Span::raw("  "),
                label("Handles"),
                Span::raw(" "),
                text(p.handles.to_string()),
            ]);
        } else {
            spans.push(Span::styled(
                format!("({})", tr("waiting")),
                Style::new().fg(th().neutral),
            ));
        }
        line(frame, spans, left.x, y, left.width, left);
        y += 1;
    }

    // 5. Runtimes — on demand (`r` or clicking `[r] read runtimes`), ADR 0004 anticheat safe.
    if y < left.bottom() {
        let mut spans = vec![row_label("Runtimes", lbl_w)];
        match runtimes
            .get(&ui.target.pid)
            .filter(|(n, _)| n == &ui.target.name)
            .map(|(_, r)| r)
        {
            Some(RuntimeStatus::Reading) => spans.push(Span::styled(
                tr("reading modules...").into_owned(),
                Style::new().fg(th().neutral),
            )),
            Some(RuntimeStatus::Ready(Ok(r))) if r.is_empty() => {
                spans.push(label("none of the known GPU runtimes"));
            }
            Some(RuntimeStatus::Ready(Ok(r))) => {
                spans.push(text(truncate_cells(&r.join(", "), val_max)));
            }
            Some(RuntimeStatus::Ready(Err(e))) => spans.push(missing(e)),
            None => {
                let btn_txt = format!("[r] {}", tr("read runtimes"));
                let btn_w = Span::raw(btn_txt.as_str()).width() as u16;
                let bx = left.x + prefix_w as u16;
                runtimes_btn = Some(Rect::new(bx, y, btn_w, 1).intersection(left));
                spans.push(Span::styled(
                    btn_txt,
                    Style::new().fg(th().accent).add_modifier(Modifier::BOLD),
                ));
                spans.push(label("  (on demand)"));
            }
        }
        line(frame, spans, left.x, y, left.width, left);
        y += 1;
    }

    // 6. Live graphs: side-by-side right column (tall!) when wide enough, else stacked bottom row.
    let gpu_slice = ui.gpu_hist.as_slices().0;
    let vram_slice = ui.vram_hist.as_slices().0;
    let vram_cap = ui.vram_total.filter(|&t| t > 0).map_or_else(
        || vram_slice.iter().copied().fold(1.0_f64, f64::max) * 1.15,
        |t| t as f64,
    );

    if let Some(right) = right_graphs {
        let top_h = right.height / 2;
        let bot_h = right.height.saturating_sub(top_h);
        let gpu_area = Rect::new(right.x, right.y, right.width, top_h);
        let vram_area = Rect::new(right.x, right.y + top_h, right.width, bot_h);
        let gpu_live = match busiest_proc_gpu(&ui.snap) {
            Some(v) => Span::styled(format!("{}%", num(v, 1)), super::usage_pct_style(v, true)),
            None => Span::styled("-", Style::new().fg(th().label)),
        };
        draw_right_graph(
            frame,
            gpu_area,
            "GPU %",
            gpu_live,
            gpu_slice,
            100.0,
            GraphColor::Value,
        );
        draw_right_graph(
            frame,
            vram_area,
            "VRAM",
            Span::styled(
                bytes(ui.snap.local),
                Style::new().fg(th().text).add_modifier(Modifier::BOLD),
            ),
            vram_slice,
            vram_cap,
            GraphColor::Fixed(th().vram_app),
        );
    } else if y < footer_y {
        let graph_h = (footer_y.saturating_sub(y)).min(2);
        let graph_area = Rect::new(left.x + 1, y, left.width.saturating_sub(2), graph_h);
        let [gpu_col, _, vram_col] = Layout::horizontal([
            Constraint::Percentage(48),
            Constraint::Length(2),
            Constraint::Percentage(48),
        ])
        .areas(graph_area);

        let draw_mini = |frame: &mut Frame<'_>,
                         col: Rect,
                         title: &str,
                         data: &[f64],
                         max_v: f64,
                         color: GraphColor| {
            let lbl = format!("{title} ");
            let lw = Span::raw(lbl.as_str()).width() as u16;
            if col.width <= lw + 4 {
                return;
            }
            line(
                frame,
                vec![Span::styled(lbl, Style::new().fg(th().label))],
                col.x,
                col.y,
                lw,
                col,
            );
            let g_rect = Rect::new(col.x + lw, col.y, col.width - lw, col.height);
            let cap = max_v.max(1.0);
            let norm: Vec<f32> = data
                .iter()
                .map(|&v| (v / cap).clamp(0.0, 1.0) as f32)
                .collect();
            frame.render_widget(Graph::new(&norm, color), g_rect);
        };

        draw_mini(frame, gpu_col, "GPU %", gpu_slice, 100.0, GraphColor::Value);
        draw_mini(
            frame,
            vram_col,
            "VRAM",
            vram_slice,
            vram_cap,
            GraphColor::Fixed(th().vram_app),
        );
    }

    // 7. Footer shortcuts
    if footer_y < inner.bottom() {
        let hints = vec![
            Span::raw(" "),
            key_span("o"),
            label(" open location  "),
            key_span("y"),
            label(" copy  "),
            key_span("r"),
            label(" runtimes  "),
            key_span("enter/esc"),
            label(" close"),
        ];
        frame.render_widget(
            Paragraph::new(Line::from(hints)),
            Rect::new(inner.x, footer_y, inner.width, 1),
        );
    }

    Some(GpuDetailHit {
        close_btn,
        open_btn,
        runtimes_btn,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_detail_updates_series_and_marks_exited_when_missing() {
        let gp0 = GpuProc {
            pid: 4242,
            name: "deadlock.exe".into(),
            local: 5 << 30,
            non_local: 140 << 20,
            committed: (5 << 30) + (320 << 20),
            paged_override: None,
            engines: Ok(vec![("3D".into(), 92.5), ("Copy".into(), 4.0)]),
        };
        let mut ui = GpuDetailUi::new(gp0.clone(), None, "game", Some(16 << 30));
        assert_eq!(ui.gpu_hist.len(), 1);
        assert_eq!(ui.gpu_hist[0], 92.5);
        let mut gp1 = gp0;
        gp1.engines = Ok(vec![("3D".into(), 60.0)]);
        gp1.local = 6 << 30;
        ui.update_from(&[gp1], None, Some("game"), Some(16 << 30));
        assert!(!ui.exited);
        assert_eq!(ui.gpu_hist.len(), 2);
        assert_eq!(ui.gpu_hist[1], 60.0);
        ui.update_from(&[], None, None, None);
        assert!(ui.exited);
    }
}
