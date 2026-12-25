//! GPU tab: the GPU + VRAM box on top when there is room (otherwise VRAM by category and the
//! adapter engines), then one row per process (engines, local/non-local/paged VRAM, CPU and RAM)
//! with runtimes on demand (Enter).

use std::collections::HashMap;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::gpu_detail;
use super::table::{
    Col, Column, NameFilter, cmp_name_ascii, col, col_center, dim, draw_scrollbar, fill,
    filter_header, flex, game_pid, note, pct_cell, plain, render_table,
};
use super::{
    RuntimeStatus, State, bar_sep, boxed_subject, empty_box_block, label, metric, missing, put,
    text, vram_bar,
};
use crate::collect::{is_3d, is_decode, is_encode};
use crate::config::Prefs;
use crate::fmt::{bytes, num};
use crate::i18n::tr;
use crate::model::{GpuProc, Metric, Missing, Proc};
use crate::ui::theme::th;
use crate::win::printable;

/// Usage of each engine type of a process (0 when it does not use one), in one pass over its
/// engines. `gpu` is the Task Manager "GPU": the engine the process uses most.
#[derive(Clone, Copy, Default)]
struct Engines {
    gpu: f64,
    three_d: f64,
    copy: f64,
    encode: f64,
    decode: f64,
    compute: f64,
}

impl Engines {
    /// `None` when the process has no engine samples.
    fn of(p: &GpuProc) -> Option<Self> {
        let list = p.engines.as_ref().ok()?;
        let mut e = Self::default();
        for (k, v) in list {
            let v = *v;
            e.gpu = e.gpu.max(v);
            if is_3d(k) {
                e.three_d = e.three_d.max(v);
            }
            if k.starts_with("Copy") {
                e.copy = e.copy.max(v);
            }
            if is_encode(k) {
                e.encode = e.encode.max(v);
            }
            if is_decode(k) {
                e.decode = e.decode.max(v);
            }
            if k.contains("Compute") || k.starts_with("Cuda") {
                e.compute = e.compute.max(v);
            }
        }
        Some(e)
    }

    /// The video column: encode, or encode and decode together on a unified codec engine.
    fn video(self, unified_video: bool) -> f64 {
        if unified_video {
            self.encode.max(self.decode)
        } else {
            self.encode
        }
    }
}

/// Columns of the GPU tab (←→ walks the table order; the last three come from the process list and
/// do not sort).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpuCol {
    Pid,
    Name,
    #[default]
    Gpu,
    ThreeD,
    Copy,
    Encode,
    Decode,
    Compute,
    Vram,
    Shared,
    Paged,
    Cpu,
    Ram,
    Path,
}

impl GpuCol {
    /// Whether the column is on screen. `unified_video`: the GPU has one engine for encoding and
    /// decoding, shown as `Codec` in the place of `Enc`.
    pub(super) fn shown(self, p: &Prefs, unified_video: bool) -> bool {
        match self {
            Self::Decode => !unified_video,
            Self::Path => p.proc_path_col,
            _ => true,
        }
    }

    fn col(self, unified_video: bool) -> Col {
        match self {
            Self::Pid => col("PID", 7, true, 0),
            Self::Name => flex("Name", 16),
            Self::Gpu => col_center("GPU%", 5, 0),
            Self::ThreeD => col_center("3D", 5, 0),
            Self::Copy => col_center("Copy", 5, 6),
            Self::Encode if unified_video => col_center("Codec", 6, 4),
            Self::Encode => col_center("Enc", 5, 4),
            Self::Decode => col_center("Dec", 5, 5),
            Self::Compute => col_center("Comp", 5, 7),
            Self::Vram => col_center("VRAM", 10, 0),
            Self::Shared => col_center("Shared", 10, 3),
            Self::Paged => col_center("Paged", 10, 8),
            Self::Cpu => col_center("CPU%", 6, 2),
            Self::Ram => col_center("RAM", 10, 2),
            Self::Path => fill("Path", 20, 9),
        }
    }

    /// Numeric value of the column (an engine without a rate = 0).
    fn key(self, p: &GpuProc, unified_video: bool) -> f64 {
        let e = || Engines::of(p).unwrap_or_default();
        match self {
            Self::Pid | Self::Name | Self::Cpu | Self::Ram | Self::Path => 0.0,
            Self::Gpu => e().gpu,
            Self::ThreeD => e().three_d,
            Self::Copy => e().copy,
            Self::Encode => e().video(unified_video),
            Self::Decode => e().decode,
            Self::Compute => e().compute,
            Self::Vram => p.local as f64,
            Self::Shared => p.non_local as f64,
            Self::Paged => p.paged() as f64,
        }
    }
}

impl Column for GpuCol {
    const ALL: &'static [Self] = &[
        Self::Pid,
        Self::Name,
        Self::Gpu,
        Self::ThreeD,
        Self::Copy,
        Self::Encode,
        Self::Decode,
        Self::Compute,
        Self::Vram,
        Self::Shared,
        Self::Paged,
        Self::Cpu,
        Self::Ram,
        Self::Path,
    ];

    fn sorts(self) -> bool {
        !matches!(self, Self::Cpu | Self::Ram | Self::Path)
    }

    /// `Dec` is part of `Codec` on a GPU with a single video engine.
    fn when_hidden(self) -> Self {
        match self {
            Self::Decode => Self::Encode,
            _ => Self::default(),
        }
    }

    fn natural_desc(self) -> bool {
        !matches!(self, Self::Pid | Self::Name)
    }
}

/// Filtered list (name or PID, as in the Processes tab) sorted by the column; ties by local VRAM
/// and then by PID (the list does not jump between equal samples).
#[cfg(test)]
pub(in crate::ui) fn sorted_gpu<'a>(
    list: &'a [GpuProc],
    sort: GpuCol,
    reverse: bool,
    filter: &str,
) -> Vec<&'a GpuProc> {
    sorted_gpu_with(list, sort, reverse, filter, false)
}

pub(in crate::ui) fn sorted_gpu_with<'a>(
    list: &'a [GpuProc],
    sort: GpuCol,
    reverse: bool,
    filter: &str,
    unified_video: bool,
) -> Vec<&'a GpuProc> {
    let f = NameFilter::new(filter);
    // Each numeric key computed once per process, not once per comparison.
    let mut v: Vec<(f64, &GpuProc)> = list
        .iter()
        .filter(|p| f.matches(&p.name, p.pid))
        .map(|p| (sort.key(p, unified_video), p))
        .collect();
    let desc = sort.natural_desc() != reverse;
    v.sort_by(|(ka, a), (kb, b)| {
        let o = match sort {
            GpuCol::Pid => a.pid.cmp(&b.pid),
            GpuCol::Name => cmp_name_ascii(&a.name, &b.name),
            _ => ka.total_cmp(kb),
        };
        let o = if desc { o.reverse() } else { o };
        o.then(b.local.cmp(&a.local)).then(a.pid.cmp(&b.pid))
    });
    v.into_iter().map(|(_, p)| p).collect()
}

pub(super) fn draw_gpu_tab(frame: &mut Frame<'_>, area: Rect, st: &mut State) {
    // With the GPU box on top, VRAM and the adapter engines are already there: the table box
    // starts with the process table.
    let (area, pane) = super::gpu_pane(frame, area, st);
    let (top_area, detail_area) = match &st.gpu_detail {
        Some(_) if area.height >= 12 => {
            let dh = gpu_detail::drawer_height(area.width, area.height);
            let [top, bot] =
                Layout::vertical([Constraint::Min(6), Constraint::Length(dh)]).areas(area);
            (top, Some(bot))
        }
        _ => (area, None),
    };
    st.sync_columns();
    let n = st.gpu_count();
    let sel = st.gpu_index(n);
    let gpu = st
        .fast
        .as_ref()
        .and_then(|f| f.gpus.as_ref().ok())
        .and_then(|l| l.get(sel));
    // With more than one GPU, the position of the one shown (`g` switches).
    let head = if n > 1 {
        format!("gpu {}/{n} processes", sel + 1)
    } else {
        "gpu processes".to_string()
    };
    let gpu_name = gpu.and_then(|g| g.name.as_ref().ok()).map(String::as_str);
    let Some(Ok(list)) = st.gpu_procs.as_deref() else {
        empty_box_block(
            frame,
            top_area,
            boxed_subject(&head, gpu_name, ""),
            st.gpu_procs.as_deref(),
        );
        if let (Some(bot), Some(ui)) = (detail_area, st.gpu_detail.as_ref()) {
            st.hits.gpu_detail = gpu_detail::draw_gpu_detail_drawer(frame, bot, ui, &st.runtimes);
        }
        return;
    };
    let unified_video = gpu.is_some_and(|g| g.unified_video);
    let rows = sorted_gpu_with(
        list,
        st.gpu_table.sort,
        st.gpu_table.reverse,
        &st.filter,
        unified_video,
    );
    // Keep the selected row highlight pinned on the inspected GPU process while the drawer is open.
    if let Some(ui) = &st.gpu_detail
        && let Some(idx) = rows
            .iter()
            .position(|p| p.pid == ui.target.pid && p.name == ui.target.name)
    {
        st.gpu_table.cursor.select(idx);
    }
    let right = if !st.filter.is_empty() || st.is_filtering() {
        filter_header(rows.len(), list.len(), &st.filter, st.is_filtering())
    } else {
        tr(&format!("{} processes", list.len())).into_owned()
    };
    let block = boxed_subject(&head, gpu_name, &right);
    let inner = block.inner(top_area);
    frame.render_widget(block, top_area);
    let min_inner = if detail_area.is_some() { 4 } else { 8 };
    if inner.height < min_inner || inner.width < 4 {
        if let (Some(bot), Some(ui)) = (detail_area, st.gpu_detail.as_ref()) {
            st.hits.gpu_detail = gpu_detail::draw_gpu_detail_drawer(frame, bot, ui, &st.runtimes);
        }
        return;
    }
    let game = game_pid(st);
    // Without the box on top, VRAM by category on the first row and the adapter engines below.
    let mut head_lines = if pane {
        Vec::new()
    } else {
        let vram = st
            .slow
            .as_ref()
            .and_then(|s| s.gpus.as_ref().ok())
            // From the slow list, like the table (`push_slow`): the fast one may have failed this cycle.
            .and_then(|l| st.slow_gpu(l))
            .map(|g| &g.vram);
        let r0 = Rect::new(inner.x, inner.y, inner.width, 1);
        let fast_gpu_err = st.fast.as_ref().and_then(|f| f.gpus.as_ref().err());
        let unified_vram = gpu.and_then(|g| match (&g.dedicated, &g.shared) {
            (Ok(ded), Ok(shr)) if g.power_is_apu => Some((*ded, *shr)),
            _ => None,
        });
        let mut head_lines = if let Some((ded, shr)) = unified_vram {
            super::draw_unified_vram_bar(frame, r0, "VRAM  ", None, ded, shr);
            super::unified_vram_legend(ded, shr, inner.width, 6)
        } else {
            match (vram, gpu, fast_gpu_err) {
                (Some(Ok(b)), Some(g), _) => {
                    let parts = super::gpu::vram_parts(b, game);
                    let value = super::bar_value(&g.dedicated);
                    vram_bar(frame, r0, "VRAM  ", (b, &parts), &g.dedicated, value, 0);
                }
                (Some(Err(e)), _, _) | (_, _, Some(e)) => {
                    note(frame, r0, label("VRAM "));
                    note(
                        frame,
                        Rect::new(inner.x + 5, inner.y, inner.width.saturating_sub(5), 1),
                        missing(e),
                    );
                }
                _ => note(frame, r0, label("VRAM: waiting")),
            }
            // Under the bar: the VRAM color legend (the same as the Overview) and the adapter engines,
            // wrapped over as many rows as they need; the table starts after them.
            super::vram_legend(vram, game, inner.width)
        };
        if let Some(g) = gpu {
            let pctm = |m: &Metric<u32>| metric(m, |v| format!("{v}%"));
            // Without NVML the usage is the busiest engine (like the Task Manager), and memory
            // activity does not exist.
            let mut spans = vec![
                label(if g.no_nvml.is_some() {
                    "adapter  busiest engine "
                } else {
                    "adapter  3D/compute "
                }),
                pctm(&g.usage),
            ];
            if g.unified_video {
                spans.extend([
                    bar_sep(),
                    Span::styled(tr("codec ").into_owned(), Style::new().fg(th().encode)),
                    pctm(&g.encoder),
                ]);
            } else {
                spans.extend([
                    bar_sep(),
                    Span::styled(tr("encoder ").into_owned(), Style::new().fg(th().encode)),
                    pctm(&g.encoder),
                    bar_sep(),
                    Span::styled(tr("decoder ").into_owned(), Style::new().fg(th().decode)),
                    pctm(&g.decoder),
                ]);
            }
            if g.no_nvml.is_none() && !matches!(g.mem_activity, Err(Missing::Neutral(_))) {
                spans.extend([bar_sep(), label("memory activity "), pctm(&g.mem_activity)]);
            }
            spans.extend([
                bar_sep(),
                label("other engine "),
                metric(&g.other_engine, |(t, v)| {
                    format!("{} {v}%", super::engine_label(t))
                }),
            ]);
            if g.unified_video
                && let Ok((t, v)) = &g.other_engine_2
            {
                spans.extend([bar_sep(), text(format!("{} {v}%", super::engine_label(t)))]);
            }
            head_lines.extend(super::wrap(spans, inner.width, 0, 9));
        }
        head_lines
    };
    // Short on height, the table keeps at least its header and 2-3 rows.
    // The VRAM bar row (absent under the GPU box).
    let vram_row = u16::from(!pane);
    let head_reserve = if detail_area.is_some() {
        vram_row + 2
    } else {
        vram_row + 4 + 3
    };
    let head_max = usize::from(inner.height.saturating_sub(head_reserve));
    head_lines.truncate(head_max.max(1));
    let head_count = head_lines.len() as u16;
    for (k, l) in head_lines.into_iter().enumerate() {
        put(
            frame,
            Paragraph::new(l),
            Rect::new(inner.x, inner.y + vram_row + k as u16, inner.width, 1),
            inner,
        );
    }
    // Detail of the selected process at the bottom (or the docked drawer when open).
    let table_y = inner.y + vram_row + head_count;
    let head_h = vram_row + head_count;
    let (detail, detail_h, table_h) = if detail_area.is_some() {
        (Vec::new(), 0u16, inner.height.saturating_sub(head_h))
    } else {
        let detail = gpu_detail(
            st,
            st.gpu_table
                .cursor
                .peek(rows.len())
                .and_then(|i| rows.get(i).copied()),
            inner.width,
        );
        // At least one process row stays (header + 1 + divider).
        let detail_h =
            (detail.len() as u16).clamp(2, inner.height.saturating_sub(head_h + 3).max(2));
        let table_h = inner.height.saturating_sub(head_h + 1 + detail_h);
        (detail, detail_h, table_h)
    };
    let layout = st.gpu_table.layout(inner.width, |c| c.col(unified_video));
    // CPU%, RAM and Path come from the process list: the PID map only when one of them shows.
    let procs: HashMap<u32, &Proc> = match st.procs.as_deref() {
        Some(Ok(l)) if layout.on_screen().any(|c| !c.sorts()) => {
            let mut m = HashMap::with_capacity(l.len());
            m.extend(l.iter().map(|p| (p.pid, p)));
            m
        }
        _ => HashMap::new(),
    };
    let engines_memo: std::cell::Cell<Option<(usize, Option<Engines>)>> = Default::default();
    let dash = || dim("-".into());
    let e = |v: Option<f64>| v.map_or_else(dash, pct_cell);
    let b = |v: u64| {
        if v == 0 {
            dim("0".into())
        } else {
            plain(bytes(v))
        }
    };
    render_table(
        frame,
        Rect::new(inner.x, table_y, inner.width, table_h),
        &mut st.gpu_table,
        &mut st.hits.list,
        &layout,
        &rows,
        |p| p.pid,
        // Only the visible columns are formatted; the engines of a row are read once for all its
        // engine columns.
        |row, p, c| {
            let eng = |f: fn(Engines) -> f64| {
                let of = match engines_memo.get() {
                    Some((r, of)) if r == row => of,
                    _ => {
                        let of = Engines::of(p);
                        engines_memo.set(Some((row, of)));
                        of
                    }
                };
                e(of.map(f))
            };
            let proc_row = || procs.get(&p.pid).copied();
            match c {
                GpuCol::Pid => dim(p.pid.to_string()),
                GpuCol::Name => {
                    let name_style = if Some(p.pid) == game {
                        Style::new().fg(th().game).add_modifier(Modifier::BOLD)
                    } else {
                        Style::new().fg(th().text)
                    };
                    (printable(&p.name), name_style)
                }
                GpuCol::Gpu => eng(|x| x.gpu),
                GpuCol::ThreeD => eng(|x| x.three_d),
                GpuCol::Copy => eng(|x| x.copy),
                GpuCol::Encode if unified_video => eng(|x| x.video(true)),
                GpuCol::Encode => eng(|x| x.encode),
                GpuCol::Decode => eng(|x| x.decode),
                GpuCol::Compute => eng(|x| x.compute),
                GpuCol::Vram => b(p.local),
                GpuCol::Shared => b(p.non_local),
                GpuCol::Paged => b(p.paged()),
                GpuCol::Cpu => proc_row().map_or_else(dash, |r| pct_cell(r.cpu)),
                GpuCol::Ram => proc_row().map_or_else(dash, |r| plain(bytes(r.mem))),
                GpuCol::Path => proc_row()
                    .and_then(|r| r.path.as_deref())
                    .map_or_else(dash, |s| dim(printable(s))),
            }
        },
    );
    if let Some(h) = &st.hits.list
        && top_area.width >= 2
    {
        draw_scrollbar(
            frame,
            top_area.right() - 1,
            h.body.y,
            h.body.height,
            h.offset,
            usize::from(h.body.height),
            h.len,
        );
    }
    if detail_h > 0 {
        let detail_y = inner.y + inner.height - detail_h;
        for (k, l) in detail.into_iter().take(usize::from(detail_h)).enumerate() {
            put(
                frame,
                Paragraph::new(l),
                Rect::new(inner.x, detail_y + k as u16, inner.width, 1),
                inner,
            );
        }
        // Divider above the detail.
        put(
            frame,
            Paragraph::new(Span::styled(
                "─".repeat(usize::from(inner.width)),
                Style::new().fg(th().border),
            )),
            Rect::new(inner.x, detail_y - 1, inner.width, 1),
            inner,
        );
    }
    if let (Some(bot), Some(ui)) = (detail_area, st.gpu_detail.as_ref()) {
        st.hits.gpu_detail = gpu_detail::draw_gpu_detail_drawer(frame, bot, ui, &st.runtimes);
    }
}

/// GPU tab detail: every engine of the selected process, runtimes and the process list failure
/// (without the list the "CPU% · RAM" column shows "-"), wrapped to `width`.
fn gpu_detail(st: &State, sel: Option<&GpuProc>, width: u16) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    if let Some(p) = sel {
        let mut l1 =
            vec![text(format!("{} ({})", printable(&p.name), p.pid)).add_modifier(Modifier::BOLD)];
        l1.push(label("  engines"));
        match &p.engines {
            Ok(list) if list.iter().any(|(_, v)| *v >= 0.05) => {
                for (i, (k, v)) in list.iter().filter(|(_, v)| *v >= 0.05).enumerate() {
                    let sepr = if i == 0 { " " } else { " · " };
                    l1.push(text(format!("{sepr}{} {}%", printable(k), num(*v, 1))));
                }
            }
            Ok(_) => l1.push(label(" idle")),
            Err(e) => {
                l1.push(Span::raw(" "));
                l1.push(missing(e));
            }
        }
        out.extend(super::wrap(l1, width, 0, 2));
        let mut l2 = vec![label("runtimes ")];
        match st
            .runtimes
            .get(&p.pid)
            .filter(|(n, _)| n == &p.name)
            .map(|(_, r)| r)
        {
            Some(RuntimeStatus::Reading) => l2.push(Span::styled(
                tr("reading modules...").into_owned(),
                Style::new().fg(th().neutral),
            )),
            Some(RuntimeStatus::Ready(Ok(r))) if r.is_empty() => {
                l2.push(label("none of the known GPU runtimes"))
            }
            Some(RuntimeStatus::Ready(Ok(r))) => l2.push(text(r.join(", "))),
            Some(RuntimeStatus::Ready(Err(e))) => l2.push(missing(e)),
            None => l2.push(label(
                "press enter for process details (r reads modules; never on RTSS-hooked apps)",
            )),
        }
        out.extend(super::wrap(l2, width, 0, 2));
    }
    if let Some(Err(e)) = st.procs.as_deref() {
        out.extend(super::wrap(
            vec![label("CPU% · RAM "), missing(e)],
            width,
            0,
            2,
        ));
    }
    out
}
