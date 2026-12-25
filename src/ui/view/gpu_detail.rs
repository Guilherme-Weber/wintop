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

use std::collections::HashMap;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use super::drawer::{
    DetailPath, Drawer, MiniGraph, MiniHistory, SIDE_BY_SIDE_MIN_W, truncate_cells,
};
use super::state::{GpuDetailHit, RuntimeStatus};
use super::table::pct_cell;
use super::{key_span, label, line, missing, text};
use crate::collect::proc_ctl::ProcTarget;
use crate::fmt::{bytes, num};
use crate::i18n::tr;
use crate::model::{GpuProc, Proc};
use crate::ui::theme::th;
use crate::ui::widgets::{GraphColor, Meter};
use crate::win::{printable, printable_cow};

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
    pub gpu_hist: MiniHistory,
    pub vram_hist: MiniHistory,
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
        Self {
            gpu_hist: MiniHistory::new(busiest_proc_gpu(&snap).unwrap_or(0.0)),
            vram_hist: MiniHistory::new(snap.local as f64),
            target,
            snap,
            proc_snap,
            category,
            vram_total,
            path: DetailPath::Loading,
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
            self.gpu_hist.push(busiest_proc_gpu(gp).unwrap_or(0.0));
            self.vram_hist.push(gp.local as f64);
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
    let d = Drawer::open(
        frame,
        area,
        "GPU Process",
        &subject,
        &["Path", "VRAM", "Engines", "Process", "Runtimes"],
    );
    let close_btn = d.close_btn;
    if !d.has_room() {
        return Some(GpuDetailHit {
            close_btn,
            open_btn: None,
            runtimes_btn: None,
        });
    }
    let left = d.left;
    let prefix_w = d.value_x();
    let val_max = d.value_w();

    let mut y = left.y;
    let mut open_btn = None;
    let mut runtimes_btn = None;

    // 1. Path + [o] open
    if y < left.bottom() {
        open_btn = d.path_row(frame, y, &ui.path);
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
        let left_spans = vec![d.label("VRAM"), text(left_val)];
        let left_w: usize = left_spans.iter().map(Span::width).sum();
        if d.side_by_side() {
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
        let mut spans = vec![d.label("Engines")];
        match &ui.snap.engines {
            Ok(list) if !list.is_empty() => {
                let mut sorted: Vec<(&str, f64)> =
                    list.iter().map(|(k, v)| (k.as_str(), *v)).collect();
                sorted.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
                let mut used = 0usize;
                for (i, (k, v)) in sorted.into_iter().enumerate() {
                    let sep = if i == 0 { "" } else { " · " };
                    let (pct_txt, pct_style) = pct_cell(v);
                    let name = printable_cow(k);
                    let chunk_w =
                        sep.len() + Span::raw(name.as_ref()).width() + 1 + pct_txt.len() + 1;
                    if used > 0 && used + chunk_w > val_max {
                        spans.push(Span::styled("…", Style::new().fg(th().label)));
                        break;
                    }
                    if !sep.is_empty() {
                        spans.push(Span::styled(sep, Style::new().fg(th().label)));
                    }
                    spans.push(Span::styled(
                        format!("{name} "),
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
        let mut spans = vec![d.label("Process")];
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
        let mut spans = vec![d.label("Runtimes")];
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
    let gpu_slice = ui.gpu_hist.samples();
    let vram_slice = ui.vram_hist.samples();
    let vram_cap = ui.vram_total.filter(|&t| t > 0).map_or_else(
        || vram_slice.iter().copied().fold(1.0_f64, f64::max) * 1.15,
        |t| t as f64,
    );

    let gpu_live = match busiest_proc_gpu(&ui.snap) {
        Some(v) => Span::styled(format!("{}%", num(v, 1)), super::usage_pct_style(v, true)),
        None => Span::styled("-", Style::new().fg(th().label)),
    };
    d.graphs(
        frame,
        y,
        1,
        [
            MiniGraph {
                title: "GPU %",
                live: gpu_live,
                data: gpu_slice,
                max: 100.0,
                color: GraphColor::Value,
            },
            MiniGraph {
                title: "VRAM",
                live: Span::styled(
                    bytes(ui.snap.local),
                    Style::new().fg(th().text).add_modifier(Modifier::BOLD),
                ),
                data: vram_slice,
                max: vram_cap,
                color: GraphColor::Fixed(th().vram_app),
            },
        ],
    );

    // 7. Footer shortcuts
    d.footer(
        frame,
        vec![
            Span::raw(" "),
            key_span("o"),
            label(" open location  "),
            key_span("y"),
            label(" copy  "),
            key_span("r"),
            label(" runtimes  "),
            key_span("enter/esc"),
            label(" close"),
        ],
    );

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
        assert_eq!(ui.gpu_hist.samples().len(), 1);
        assert_eq!(ui.gpu_hist.samples()[0], 92.5);
        let mut gp1 = gp0;
        gp1.engines = Ok(vec![("3D".into(), 60.0)]);
        gp1.local = 6 << 30;
        ui.update_from(&[gp1], None, Some("game"), Some(16 << 30));
        assert!(!ui.exited);
        assert_eq!(ui.gpu_hist.samples().len(), 2);
        assert_eq!(ui.gpu_hist.samples()[1], 60.0);
        ui.update_from(&[], None, None, None);
        assert!(ui.exited);
    }
}
