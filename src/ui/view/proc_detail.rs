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

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use super::drawer::{
    DetailPath, Drawer, MiniGraph, MiniHistory, SIDE_BY_SIDE_MIN_W, truncate_cells,
};
use super::state::ProcDetailHit;
use super::{key_span, label, label_raw, line, text};
use crate::collect::proc_ctl::ProcTarget;
use crate::collect::proc_net::ProcConn;
use crate::fmt::{bytes, num};
use crate::i18n::tr;
use crate::model::{Metric, Missing, Proc};
use crate::ui::theme::th;
use crate::ui::widgets::GraphColor;
use crate::win::printable;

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
    pub cpu_hist: MiniHistory,
    pub mem_hist: MiniHistory,
}

impl ProcDetailUi {
    pub fn new(snap: Proc, parent_name: Option<String>) -> Self {
        let target = ProcTarget::from(&snap);
        Self {
            cpu_hist: MiniHistory::new(snap.cpu),
            mem_hist: MiniHistory::new(snap.mem as f64),
            target,
            snap,
            parent_name,
            exited: false,
            path: DetailPath::Loading,
            command: DetailCmd::Idle,
            conns: DetailConns::Loading,
            started_at: None,
            elapsed_secs: None,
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
            self.cpu_hist.push(p.cpu);
            self.mem_hist.push(p.mem as f64);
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
    let d = Drawer::open(
        frame,
        area,
        "Process",
        &subject,
        &[
            "Path", "Command", "User", "Started", "Package", "CPU", "Memory", "Disk", "Network",
        ],
    );
    let close_btn = d.close_btn;
    if !d.has_room() {
        return Some(ProcDetailHit {
            close_btn,
            open_btn: None,
            cmd_btn: None,
        });
    }
    let left = d.left;
    let prefix_w = d.value_x();
    let val_max = d.value_w();

    let mut y = left.y;
    let mut open_btn = None;
    let mut cmd_btn = None;

    // 1. Path + [o] open
    if y < left.bottom() {
        open_btn = d.path_row(frame, y, &ui.path);
        y += 1;
    }

    // 2. Command (on demand)
    if y < left.bottom() {
        let mut spans = vec![d.label("Command")];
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
            d.label("User"),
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
            d.label("Started"),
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
            d.label("Package"),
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
            d.label("CPU"),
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
            d.label("Memory"),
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
        let mut spans = vec![d.label("Disk")];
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
        let mut spans = vec![d.label("Network")];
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
            let reserve = if d.side_by_side() { 0 } else { 2 };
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
    let cpu_slice = ui.cpu_hist.samples();
    let cpu_max = cpu_slice
        .iter()
        .copied()
        .fold(10.0_f64, f64::max)
        .min(100.0);
    let mem_slice = ui.mem_hist.samples();
    let mem_max = mem_slice.iter().copied().fold(1.0_f64, f64::max) * 1.15;

    d.graphs(
        frame,
        y,
        2,
        [
            MiniGraph {
                title: "CPU %",
                live: Span::styled(
                    format!("{}%", num(ui.snap.cpu, 1)),
                    super::usage_pct_style(ui.snap.cpu, true),
                ),
                data: cpu_slice,
                max: cpu_max,
                color: GraphColor::Value,
            },
            MiniGraph {
                title: "RAM",
                live: Span::styled(
                    bytes(ui.snap.mem),
                    Style::new().fg(th().text).add_modifier(Modifier::BOLD),
                ),
                data: mem_slice,
                max: mem_max,
                color: GraphColor::Fixed(th().ram_in_use),
            },
        ],
    );

    // 9. Footer shortcuts
    d.footer(
        frame,
        vec![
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
        ],
    );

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
        assert_eq!(ui.cpu_hist.samples().len(), 1);
        let mut p1 = p0;
        p1.cpu = 12.5;
        p1.mem = 20 << 20;
        ui.update_from(&[p1], Some(100 + 60 * 10_000_000));
        assert!(!ui.exited);
        assert_eq!(ui.elapsed_secs, Some(60));
        assert_eq!(ui.cpu_hist.samples().len(), 2);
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
