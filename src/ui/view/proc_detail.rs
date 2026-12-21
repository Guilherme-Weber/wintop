//! Docked bottom Process Detail drawer (`Enter` on the Processes tab).
//!
//! Shows live counters from `SystemFullProcessInformation` (class 148, zero process handles):
//! user account, session, parent, start time, base priority, CPU user/kernel time, context
//! switches, private/peak/virtual memory, hard faults, real disk read/write vs total I/O,
//! optional Store package, and live mini-graphs of CPU % and RAM for the pinned PID.
//!
//! - Executable path comes from the kernel (`SystemProcessIdInformation`, no handle) in a short
//!   background job when the drawer opens.
//! - Command line is **on demand only** (`c` key or clicking `[c] read`): never opens the active
//!   game or any RTSS-hooked process (ADR 0004).
//! - Because the drawer is docked below the table rather than floating over text, its CPU/RAM
//!   mini-graphs automatically render in Sixel when `graph_symbols = "sixel"`.

use std::collections::VecDeque;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};

use super::state::ProcDetailHit;
use super::{label, label_raw, line, text, v_divider};
use crate::collect::proc_ctl::ProcTarget;
use crate::collect::proc_net::ProcConn;
use crate::fmt::{bytes, num};
use crate::i18n::tr;
use crate::model::{Metric, Missing, Proc};
use crate::ui::theme::th;
use crate::ui::widgets::{Graph, GraphColor};
use crate::win::printable;

/// Maximum samples kept in the per-process CPU/RAM mini-graphs while the modal is open.
const MINI_HISTORY: usize = 120;

/// The last `MINI_HISTORY` values of a mini-graph scaled to 0..=1 by `max_v` (at least 1), in a
/// stack buffer: `(buffer, used length)`.
pub(super) fn mini_samples(data: &[f64], max_v: f64) -> ([f32; MINI_HISTORY], usize) {
    let cap = max_v.max(1.0);
    let tail = &data[data.len().saturating_sub(MINI_HISTORY)..];
    let mut out = [0.0; MINI_HISTORY];
    for (o, &v) in out.iter_mut().zip(tail) {
        *o = (v / cap).clamp(0.0, 1.0) as f32;
    }
    (out, tail.len())
}

/// Async executable path lookup state (kernel `SystemProcessIdInformation`, no handle).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DetailPath {
    #[default]
    Loading,
    Ready(Result<String, String>),
}

/// On-demand command line lookup state (triggered only when the user presses `c`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DetailCmd {
    #[default]
    Idle,
    Loading,
    Ready(Metric<String>),
}

/// Async TCP/UDP socket table lookup state for the opened PID (`GetExtendedTcpTable`/`UdpTable`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DetailConns {
    #[default]
    Loading,
    Ready(Result<Vec<ProcConn>, String>),
}

/// Modal state for the Process Detail panel (`Enter` on Processes tab).
#[derive(Clone, Debug, PartialEq)]
pub struct ProcDetailUi {
    pub target: ProcTarget,
    pub snap: Proc,
    pub parent_name: Option<String>,
    pub exited: bool,
    pub path: DetailPath,
    pub command: DetailCmd,
    pub conns: DetailConns,
    /// Local start timestamp (`YYYY-MM-DD HH:MM`), formatted when the modal opens.
    pub started_at: Option<String>,
    /// Elapsed wall-clock seconds since process start (updated on each slow tick).
    pub elapsed_secs: Option<u64>,
    pub cpu_hist: VecDeque<f64>,
    pub mem_hist: VecDeque<f64>,
}

impl ProcDetailUi {
    pub fn new(snap: Proc, parent_name: Option<String>) -> Self {
        let target = ProcTarget::from(&snap);
        let mut cpu_hist = VecDeque::with_capacity(MINI_HISTORY);
        let mut mem_hist = VecDeque::with_capacity(MINI_HISTORY);
        cpu_hist.push_back(snap.cpu);
        mem_hist.push_back(snap.mem as f64);
        Self {
            target,
            snap,
            parent_name,
            exited: false,
            path: DetailPath::Loading,
            command: DetailCmd::Idle,
            conns: DetailConns::Loading,
            started_at: None,
            elapsed_secs: None,
            cpu_hist,
            mem_hist,
        }
    }

    /// Updates live counters and mini-graph series from a fresh process list.
    pub fn update_from(&mut self, list: &[Proc], now_ft: Option<u64>) {
        if let Some(p) = list
            .iter()
            .find(|p| p.pid == self.target.pid && p.create == self.target.create)
        {
            self.exited = false;
            self.snap = p.clone();
            self.parent_name = list
                .iter()
                .find(|q| q.pid == p.parent && q.pid != p.pid && q.create <= p.create)
                .map(|q| q.name.clone());
            if let Some(now) = now_ft
                && p.create > 0
                && now >= p.create
            {
                self.elapsed_secs = Some((now - p.create) / 10_000_000);
            }
            if self.cpu_hist.len() == MINI_HISTORY {
                self.cpu_hist.pop_front();
            }
            self.cpu_hist.push_back(p.cpu);
            self.cpu_hist.make_contiguous();
            if self.mem_hist.len() == MINI_HISTORY {
                self.mem_hist.pop_front();
            }
            self.mem_hist.push_back(p.mem as f64);
            self.mem_hist.make_contiguous();
        } else {
            self.exited = true;
        }
    }
}

/// Formats a duration in seconds compactly (`3h 12m`, `41m 02s`, `14s`).
pub(super) fn fmt_duration(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h >= 24 {
        format!("{}d {}h", h / 24, h % 24)
    } else if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

/// Formats large integer counters compactly (`48.2 M`, `12.4 K`, `1 204`).
pub(super) fn fmt_count(v: u64) -> String {
    if v >= 1_000_000_000 {
        format!("{} B", num(v as f64 / 1e9, 1))
    } else if v >= 1_000_000 {
        format!("{} M", num(v as f64 / 1e6, 1))
    } else if v >= 10_000 {
        format!("{} K", num(v as f64 / 1e3, 1))
    } else {
        v.to_string()
    }
}

/// Maps Windows kernel `BasePriority` to a readable priority class name.
pub(super) const fn base_priority_label(base: i32) -> &'static str {
    match base {
        ..=4 => "Low",
        5..=6 => "Below normal",
        7..=8 => "Normal",
        9..=10 => "Above normal",
        11..=15 => "High",
        16.. => "Realtime",
    }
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

/// Minimum inner width to split the docked detail drawer into text (left) + tall live graphs (right).
pub(super) const SIDE_BY_SIDE_MIN_W: u16 = 100;

/// Splits a drawer's inner content region (above the footer row) into `(left_info, right_graphs)`
/// when wide enough, drawing the vertical divider between them.
pub(super) fn split_drawer_panes(
    frame: &mut Frame<'_>,
    inner: Rect,
    content_h: u16,
) -> (Rect, Option<Rect>) {
    if inner.width >= SIDE_BY_SIDE_MIN_W && content_h >= 6 {
        let left_w = (inner.width * 65 / 100)
            .clamp(81, 104)
            .min(inner.width.saturating_sub(24));
        let div_x = inner.x + left_w;
        v_divider(frame, div_x, inner.y, content_h, inner);
        let left = Rect::new(inner.x, inner.y, left_w, content_h);
        let right = Rect::new(
            div_x + 1,
            inner.y,
            inner.width.saturating_sub(left_w + 1),
            content_h,
        );
        (left, Some(right))
    } else {
        (Rect::new(inner.x, inner.y, inner.width, content_h), None)
    }
}

/// Draws a single right-pane live graph section: one header line (`title` + live value) followed
/// by a Sixel/Braille `Graph` filling the remaining vertical rows.
pub(super) fn draw_right_graph(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    live: Span<'static>,
    data: &[f64],
    max_v: f64,
    color: GraphColor,
) {
    if area.width < 8 || area.height < 2 {
        return;
    }
    let head = vec![
        Span::raw(" "),
        Span::styled(title.to_string(), Style::new().fg(th().label)),
        Span::raw("  "),
        live,
    ];
    line(frame, head, area.x, area.y, area.width, area);
    let g_rect = Rect::new(
        area.x + 1,
        area.y + 1,
        area.width.saturating_sub(2),
        area.height - 1,
    );
    if g_rect.width >= 4 && g_rect.height >= 1 {
        let (norm, n) = mini_samples(data, max_v);
        frame.render_widget(Graph::new(&norm[..n], color), g_rect);
    }
}

/// Desired outer height (including top/bottom borders) of the docked bottom Process Detail drawer,
/// leaving at least 6 lines for the process list box above (4 on very short terminals).
pub(super) fn drawer_height(ui: &ProcDetailUi, avail_w: u16, avail_h: u16) -> u16 {
    let has_pkg = u16::from(ui.snap.package.is_some());
    let max_conns: usize = if avail_h >= 34 { 3 } else { 2 };
    let conn_detail_rows: u16 = match &ui.conns {
        DetailConns::Ready(Ok(list)) if !list.is_empty() => list.len().min(max_conns) as u16,
        _ => 0,
    };
    let side_by_side = avail_w.saturating_sub(2) >= SIDE_BY_SIDE_MIN_W;
    // Inner rows: Path, Command, User, Started, [Package], CPU, Memory, Disk, Network + endpoints,
    // plus 2 graph rows ONLY when stacked vertically, plus footer row.
    let graph_rows: u16 = if side_by_side { 0 } else { 2 };
    let desired_inner = 9 + has_pkg + conn_detail_rows + graph_rows;
    let min_table = if avail_h >= 16 { 6 } else { 4 };
    let max_drawer = avail_h.saturating_sub(min_table).max(6);
    (desired_inner + 2).min(max_drawer).min(avail_h)
}

/// Builds a rounded panel border with a left `"Title · subject"` header and a clickable
/// `[× close]` button on the top-right border, returning `(block, close_btn_rect)`.
pub(super) fn drawer_block(
    title: &str,
    subject: &str,
    area: Rect,
) -> (Block<'static>, Option<Rect>) {
    let title_style = Style::new().fg(th().title).add_modifier(Modifier::BOLD);
    let left_spans = vec![
        Span::raw(" "),
        Span::styled(printable(&tr(title)), title_style),
        Span::styled(format!(" · {}", printable(subject)), title_style),
        Span::raw(" "),
    ];
    let close_txt = format!("[× {}]", tr("close"));
    let close_w = Span::raw(close_txt.as_str()).width() as u16;
    let close_btn = if area.width > close_w + 4 {
        // Right-aligned title sits immediately left of the top-right `╮` corner (`area.right() - 1`)
        // with one trailing space inside the title: `[× close]` ends at `area.right() - 2`.
        let bx = area.x + area.width - 2 - close_w;
        Some(Rect::new(bx, area.y, close_w, 1))
    } else {
        None
    };
    let mut b = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(th().border))
        .title(Line::from(left_spans));
    if close_btn.is_some() {
        b = b.title(
            Line::from(vec![
                Span::raw(" "),
                Span::styled(
                    close_txt,
                    Style::new().fg(th().accent).add_modifier(Modifier::BOLD),
                ),
                Span::raw(" "),
            ])
            .right_aligned(),
        );
    }
    (b, close_btn)
}

/// Draws the docked bottom Process Detail drawer and returns clickable `[× close]` / `[o] open` /
/// `[c] read command line` regions.
pub(super) fn draw_proc_detail_drawer(
    frame: &mut Frame<'_>,
    area: Rect,
    ui: &ProcDetailUi,
) -> Option<ProcDetailHit> {
    if area.width < 36 || area.height < 6 {
        return None;
    }
    let conn_cap: usize = if area.height >= 16 { 3 } else { 2 };
    let conn_detail_rows: u16 = match &ui.conns {
        DetailConns::Ready(Ok(list)) if !list.is_empty() => list.len().min(conn_cap) as u16,
        _ => 0,
    };

    let subject = if ui.exited {
        format!(
            "{} {} ({})",
            ui.target.pid,
            printable(&ui.target.name),
            tr("exited")
        )
    } else {
        format!("{} {}", ui.target.pid, printable(&ui.target.name))
    };
    let (block, close_btn) = drawer_block("Process", &subject, area);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 4 || inner.width < 30 {
        return Some(ProcDetailHit {
            close_btn,
            open_btn: None,
            cmd_btn: None,
        });
    }

    let footer_y = inner.bottom().saturating_sub(1);
    let content_h = footer_y.saturating_sub(inner.y);
    let (left, right_graphs) = split_drawer_panes(frame, inner, content_h);
    let stacked_graphs = right_graphs.is_none();

    let lbl_w = [
        "Path", "Command", "User", "Started", "Package", "CPU", "Memory", "Disk", "Network",
    ]
    .iter()
    .map(|k| Span::raw(tr(k).as_ref()).width())
    .max()
    .unwrap_or(8)
        + 1;
    let prefix_w = lbl_w + 2;
    let val_max = usize::from(left.width).saturating_sub(prefix_w + 1);

    let mut y = left.y;
    let mut open_btn = None;
    let mut cmd_btn = None;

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

    // 2. Command (on demand)
    if y < left.bottom() {
        let mut spans = vec![row_label("Command", lbl_w)];
        match &ui.command {
            DetailCmd::Idle => {
                let btn_txt = format!("[c] {}", tr("read command line"));
                let btn_w = Span::raw(btn_txt.as_str()).width() as u16;
                let bx = left.x + prefix_w as u16;
                cmd_btn = Some(Rect::new(bx, y, btn_w, 1).intersection(left));
                spans.push(Span::styled(
                    btn_txt,
                    Style::new().fg(th().accent).add_modifier(Modifier::BOLD),
                ));
                spans.push(label("  (on demand)"));
            }
            DetailCmd::Loading => {
                spans.push(Span::styled(
                    format!("({})", tr("reading...")),
                    Style::new().fg(th().neutral),
                ));
            }
            DetailCmd::Ready(Ok(cmd)) => {
                spans.push(text(truncate_cells(&printable(cmd), val_max)));
            }
            DetailCmd::Ready(Err(Missing::Neutral(s))) => {
                spans.push(Span::styled(
                    truncate_cells(&printable(&tr(s)), val_max),
                    Style::new().fg(th().neutral),
                ));
            }
            DetailCmd::Ready(Err(Missing::Fail(s))) => {
                spans.push(Span::styled(
                    truncate_cells(&printable(&tr(s)), val_max),
                    Style::new().fg(th().fail),
                ));
            }
        }
        line(frame, spans, left.x, y, left.width, left);
        y += 1;
    }

    // 3. User · Session · Parent
    if y < left.bottom() {
        let user_str = ui
            .snap
            .user
            .as_deref()
            .map_or_else(|| "-".to_string(), printable);
        let parent_str = match &ui.parent_name {
            Some(name) => format!("{} ({})", printable(name), ui.snap.parent),
            None if ui.snap.parent == 0 => "-".into(),
            None => format!("PID {}", ui.snap.parent),
        };
        let spans = vec![
            row_label("User", lbl_w),
            text(user_str),
            Span::raw("  "),
            label("Session"),
            Span::raw(" "),
            text(ui.snap.session_id.to_string()),
            Span::raw("  "),
            label("Parent"),
            Span::raw(" "),
            text(parent_str),
        ];
        line(frame, spans, left.x, y, left.width, left);
        y += 1;
    }

    // 4. Started · Priority · Threads · Handles
    if y < left.bottom() {
        let started = match (&ui.started_at, ui.elapsed_secs) {
            (Some(s), Some(e)) => format!("{s} ({})", fmt_duration(e)),
            (Some(s), None) => s.clone(),
            (None, Some(e)) => fmt_duration(e),
            (None, None) => "-".into(),
        };
        let prio = tr(base_priority_label(ui.snap.base_priority)).into_owned();
        let spans = vec![
            row_label("Started", lbl_w),
            text(started),
            Span::raw("  "),
            label("Priority"),
            Span::raw(" "),
            text(prio),
            Span::raw("  "),
            label("Threads"),
            Span::raw(" "),
            text(ui.snap.threads.to_string()),
            Span::raw("  "),
            label("Handles"),
            Span::raw(" "),
            text(ui.snap.handles.to_string()),
        ];
        line(frame, spans, left.x, y, left.width, left);
        y += 1;
    }

    // Optional Package line for Store/MSIX apps.
    if let Some(pkg) = &ui.snap.package
        && y < left.bottom()
    {
        let spans = vec![
            row_label("Package", lbl_w),
            text(truncate_cells(&printable(pkg), val_max)),
        ];
        line(frame, spans, left.x, y, left.width, left);
        y += 1;
    }

    // 5. CPU · user · kernel · ctx switches
    if y < left.bottom() {
        let user_s = fmt_duration(ui.snap.user_time / 10_000_000);
        let kern_s = fmt_duration(ui.snap.kernel_time / 10_000_000);
        let mut spans = vec![
            row_label("CPU", lbl_w),
            Span::styled(
                format!("{}%", num(ui.snap.cpu, 1)),
                super::usage_pct_style(ui.snap.cpu, true),
            ),
            Span::raw("  "),
            label("user"),
            Span::raw(" "),
            text(user_s),
            Span::raw("  "),
            label("kernel"),
            Span::raw(" "),
            text(kern_s),
        ];
        if let Some(ctx) = ui.snap.ctx_switches {
            spans.push(Span::raw("  "));
            spans.push(label("ctx switches"));
            spans.push(Span::raw(" "));
            spans.push(text(fmt_count(ctx)));
        }
        line(frame, spans, left.x, y, left.width, left);
        y += 1;
    }

    // 6. Memory · peak WS · virtual · hard faults
    if y < left.bottom() {
        let spans = vec![
            row_label("Memory", lbl_w),
            text(bytes(ui.snap.mem)),
            Span::raw(" "),
            label("private"),
            Span::raw("  "),
            label("peak WS"),
            Span::raw(" "),
            text(bytes(ui.snap.peak_ws)),
            Span::raw("  "),
            label("virtual"),
            Span::raw(" "),
            text(bytes(ui.snap.virtual_size)),
            Span::raw("  "),
            label("hard faults"),
            Span::raw(" "),
            text(fmt_count(u64::from(ui.snap.hard_faults))),
        ];
        line(frame, spans, left.x, y, left.width, left);
        y += 1;
    }

    // 7. Disk (real disk vs I/O total)
    if y < left.bottom() {
        let io_total = ui.snap.io_read_total.saturating_add(ui.snap.io_write_total);
        let mut spans = vec![row_label("Disk", lbl_w)];
        if let (Some(dr), Some(dw)) = (ui.snap.disk_read_total, ui.snap.disk_write_total) {
            spans.extend([
                label("read"),
                Span::raw(" "),
                text(bytes(dr)),
                Span::raw("  "),
                label("write"),
                Span::raw(" "),
                text(bytes(dw)),
                Span::raw(" ("),
                label("real disk, not cache"),
                Span::raw(")  "),
                label("I/O total"),
                Span::raw(" "),
                text(bytes(io_total)),
            ]);
        } else {
            spans.extend([
                label("I/O total"),
                Span::raw(" "),
                text(bytes(io_total)),
                Span::raw("  ("),
                label("read"),
                Span::raw(" "),
                text(bytes(ui.snap.io_read_total)),
                Span::raw(" / "),
                label("write"),
                Span::raw(" "),
                text(bytes(ui.snap.io_write_total)),
                Span::raw(")"),
            ]);
        }
        line(frame, spans, left.x, y, left.width, left);
        y += 1;
    }

    // 8. Network connections (TCP/UDP via GetExtendedTcpTable/UdpTable, zero handles)
    if y < left.bottom() {
        let mut spans = vec![row_label("Network", lbl_w)];
        match &ui.conns {
            DetailConns::Loading => {
                spans.push(Span::styled(
                    tr("reading...").into_owned(),
                    Style::new().fg(th().neutral),
                ));
            }
            DetailConns::Ready(Err(e)) => {
                spans.push(Span::styled(
                    truncate_cells(&printable(&tr(e)), val_max),
                    Style::new().fg(th().fail),
                ));
            }
            DetailConns::Ready(Ok(list)) if list.is_empty() => {
                spans.push(Span::styled(
                    tr("none").into_owned(),
                    Style::new().fg(th().neutral),
                ));
            }
            DetailConns::Ready(Ok(list)) => {
                let tcp = list.iter().filter(|c| c.proto.is_tcp()).count();
                let est = list
                    .iter()
                    .filter(|c| c.state == Some("ESTABLISHED"))
                    .count();
                let listen = list.iter().filter(|c| c.state == Some("LISTEN")).count();
                let udp = list.len().saturating_sub(tcp);
                let mut parts = Vec::new();
                if tcp > 0 {
                    let mut sub = Vec::new();
                    if est > 0 {
                        sub.push(format!("{est} {}", tr("established")));
                    }
                    if listen > 0 {
                        sub.push(format!("{listen} {}", tr("listen")));
                    }
                    if sub.is_empty() {
                        parts.push(format!("{tcp} TCP"));
                    } else {
                        parts.push(format!("{tcp} TCP ({})", sub.join(", ")));
                    }
                }
                if udp > 0 {
                    parts.push(format!("{udp} UDP"));
                }
                spans.push(text(truncate_cells(&parts.join(" · "), val_max)));
            }
        }
        line(frame, spans, left.x, y, left.width, left);
        y += 1;

        if let DetailConns::Ready(Ok(list)) = &ui.conns
            && !list.is_empty()
        {
            let reserve = if stacked_graphs { 2 } else { 0 };
            let max_rows = left
                .bottom()
                .saturating_sub(y)
                .saturating_sub(reserve)
                .min(conn_detail_rows) as usize;
            let show = if list.len() > max_rows && max_rows > 1 {
                max_rows - 1
            } else {
                list.len().min(max_rows)
            };
            let indent = " ".repeat(prefix_w);
            for conn in list.iter().take(show) {
                if y >= left.bottom() {
                    break;
                }
                let local = ProcConn::fmt_addr(conn.local_addr, conn.local_port);
                let desc = match (conn.remote_addr, conn.state) {
                    (Some(ra), Some(st)) => {
                        format!(
                            "{:<4}  {local} → {}  {st}",
                            conn.proto.label(),
                            ProcConn::fmt_addr(ra, conn.remote_port)
                        )
                    }
                    (None, Some(st)) => format!("{:<4}  {local}  {st}", conn.proto.label()),
                    _ => format!("{:<4}  {local}", conn.proto.label()),
                };
                let spans = vec![
                    Span::raw(indent.clone()),
                    label_raw(truncate_cells(&desc, val_max)),
                ];
                line(frame, spans, left.x, y, left.width, left);
                y += 1;
            }
            if list.len() > show && max_rows > 0 && y < left.bottom() {
                let rem = list.len() - show;
                let spans = vec![
                    Span::raw(indent),
                    Span::styled(
                        format!("+{rem} {}", tr("more")),
                        Style::new().fg(th().neutral),
                    ),
                ];
                line(frame, spans, left.x, y, left.width, left);
                y += 1;
            }
        }
    }

    // 9. Live graphs: side-by-side right column (tall!) when wide enough, else stacked bottom row.
    let cpu_slice = ui.cpu_hist.as_slices().0;
    let cpu_max = cpu_slice
        .iter()
        .copied()
        .fold(10.0_f64, f64::max)
        .min(100.0);
    let mem_slice = ui.mem_hist.as_slices().0;
    let mem_max = mem_slice.iter().copied().fold(1.0_f64, f64::max) * 1.15;

    if let Some(right) = right_graphs {
        let top_h = right.height / 2;
        let bot_h = right.height.saturating_sub(top_h);
        let cpu_area = Rect::new(right.x, right.y, right.width, top_h);
        let ram_area = Rect::new(right.x, right.y + top_h, right.width, bot_h);
        draw_right_graph(
            frame,
            cpu_area,
            "CPU %",
            Span::styled(
                format!("{}%", num(ui.snap.cpu, 1)),
                super::usage_pct_style(ui.snap.cpu, true),
            ),
            cpu_slice,
            cpu_max,
            GraphColor::Value,
        );
        draw_right_graph(
            frame,
            ram_area,
            "RAM",
            Span::styled(
                bytes(ui.snap.mem),
                Style::new().fg(th().text).add_modifier(Modifier::BOLD),
            ),
            mem_slice,
            mem_max,
            GraphColor::Fixed(th().ram_in_use),
        );
    } else if y + 1 < footer_y {
        let graph_h = (footer_y.saturating_sub(y)).min(2);
        let graph_area = Rect::new(left.x + 1, y, left.width.saturating_sub(2), graph_h);
        let [cpu_col, _, ram_col] = Layout::horizontal([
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
            let (norm, n) = mini_samples(data, max_v);
            frame.render_widget(Graph::new(&norm[..n], color), g_rect);
        };

        draw_mini(
            frame,
            cpu_col,
            "CPU %",
            cpu_slice,
            cpu_max,
            GraphColor::Value,
        );
        draw_mini(
            frame,
            ram_col,
            "RAM",
            mem_slice,
            mem_max,
            GraphColor::Fixed(th().ram_in_use),
        );
    }

    // 9. Footer shortcuts
    if footer_y < inner.bottom() {
        let hints = vec![
            Span::raw(" "),
            key_span("o"),
            label(" open location  "),
            key_span("c"),
            label(" read command  "),
            key_span("y"),
            label(" copy  "),
            key_span("a"),
            label(" affinity  "),
            key_span("n"),
            label(" priority  "),
            key_span("r"),
            label(" refresh  "),
            key_span("enter/esc"),
            label(" close"),
        ];
        frame.render_widget(
            Paragraph::new(Line::from(hints)),
            Rect::new(inner.x, footer_y, inner.width, 1),
        );
    }

    Some(ProcDetailHit {
        close_btn,
        open_btn,
        cmd_btn,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_and_count_formatting() {
        assert_eq!(fmt_duration(9), "9s");
        assert_eq!(fmt_duration(2462), "41m 02s");
        assert_eq!(fmt_duration(3 * 3600 + 12 * 60), "3h 12m");
        assert_eq!(fmt_duration(27 * 3600), "1d 3h");
        assert_eq!(fmt_count(1204), "1204");
        assert_eq!(fmt_count(12_400), "12.4 K");
        assert_eq!(fmt_count(48_200_000), "48.2 M");
    }

    #[test]
    fn detail_updates_series_and_marks_exited_when_missing() {
        let p0 = Proc {
            pid: 500,
            parent: 4,
            name: "app.exe".into(),
            create: 100,
            cpu: 5.0,
            mem: 10 << 20,
            ..Default::default()
        };
        let mut ui = ProcDetailUi::new(p0.clone(), None);
        assert_eq!(ui.cpu_hist.len(), 1);
        let mut p1 = p0;
        p1.cpu = 12.5;
        p1.mem = 20 << 20;
        ui.update_from(&[p1], Some(100 + 60 * 10_000_000));
        assert!(!ui.exited);
        assert_eq!(ui.elapsed_secs, Some(60));
        assert_eq!(ui.cpu_hist.len(), 2);
        // PID reused with different creation time -> treated as exited.
        let reused = Proc {
            pid: 500,
            create: 999,
            name: "other.exe".into(),
            ..Default::default()
        };
        ui.update_from(&[reused], None);
        assert!(ui.exited);
    }
}
