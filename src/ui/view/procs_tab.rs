//! Processes tab: the CPU + memory box on top when there is room, then a btop-style table (sort
//! by column with ←→, `i` inverts, `/` filters, `e` shows the parent → children tree) from
//! `SystemProcessInformation`.

use std::collections::HashMap;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};

use super::proc_detail;
use super::table::{
    Col, SortCol, cmp_name_ascii, col, col_center, dim, draw_scrollbar, fill, filter_header, flex,
    game_pid, matches_filter, pct_cell, plain, rate, render_table,
};
use super::{State, boxed_subject, empty_box};
use crate::fmt::bytes;
use crate::i18n::tr;
use crate::model::Proc;
use crate::ui::theme::th;
use crate::win::printable;

/// Sort column of the Processes tab (←→ walks the table order).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProcSort {
    Pid,
    Name,
    User,
    #[default]
    Cpu,
    Mem,
    Commit,
    Threads,
    Handles,
    Disk,
    Read,
    Write,
    Conns,
    Path,
}

impl SortCol for ProcSort {
    const ALL: &'static [Self] = &[
        Self::Pid,
        Self::Name,
        Self::User,
        Self::Cpu,
        Self::Mem,
        Self::Commit,
        Self::Threads,
        Self::Handles,
        Self::Disk,
        Self::Read,
        Self::Write,
        Self::Conns,
        Self::Path,
    ];

    fn natural_desc(self) -> bool {
        !matches!(self, Self::Pid | Self::Name | Self::User | Self::Path)
    }
}

fn proc_cols(show_user: bool, show_disk: bool, show_conns: bool, show_path: bool) -> [Col; 13] {
    [
        col("PID", 7, true, 0),
        flex("Name", 16),
        if show_user {
            col("User", 16, false, 5)
        } else {
            col("", 0, false, 0)
        },
        col_center("CPU%", 6, 0),
        col_center("Memory", 10, 0),
        col_center("Commit", 10, 4),
        col("Threads", 8, true, 3),
        col("Handles", 8, true, 6),
        if show_disk {
            col_center("Disk", 11, 1)
        } else {
            col("", 0, true, 0)
        },
        col_center("Read", 11, 2),
        col_center("Write", 11, 3),
        if show_conns {
            col_center("Conns", 7, 5)
        } else {
            col("", 0, true, 0)
        },
        if show_path {
            fill("Path", 20, 7)
        } else {
            col("", 0, false, 0)
        },
    ]
}

/// Filtered and sorted list (apart from the drawing, for tests).
pub(super) fn sorted_procs<'a>(
    list: &'a [Proc],
    sort: ProcSort,
    reverse: bool,
    filter: &str,
) -> Vec<&'a Proc> {
    let f = filter.to_lowercase();
    let mut v: Vec<&Proc> = list
        .iter()
        .filter(|p| matches_filter(&p.name, p.pid, &f))
        .collect();
    let desc = sort.natural_desc() != reverse;
    v.sort_by(|a, b| {
        let o = match sort {
            ProcSort::Pid => a.pid.cmp(&b.pid),
            ProcSort::Name => cmp_name_ascii(&a.name, &b.name),
            ProcSort::User => {
                cmp_name_ascii(a.short_user().unwrap_or(""), b.short_user().unwrap_or(""))
            }
            ProcSort::Cpu => a.cpu.total_cmp(&b.cpu),
            ProcSort::Mem => a.mem.cmp(&b.mem),
            ProcSort::Commit => a.commit.cmp(&b.commit),
            ProcSort::Threads => a.threads.cmp(&b.threads),
            ProcSort::Handles => a.handles.cmp(&b.handles),
            ProcSort::Disk => a.disk_rate().total_cmp(&b.disk_rate()),
            ProcSort::Read => a.io_read.total_cmp(&b.io_read),
            ProcSort::Write => a.io_write.total_cmp(&b.io_write),
            ProcSort::Conns => a.connections.unwrap_or(0).cmp(&b.connections.unwrap_or(0)),
            ProcSort::Path => cmp_name_ascii(
                a.path.as_deref().unwrap_or(""),
                b.path.as_deref().unwrap_or(""),
            ),
        };
        // Stable tie-break by PID (the list does not "jump" between equal samples).
        let o = if desc { o.reverse() } else { o };
        o.then(a.pid.cmp(&b.pid))
    });
    v
}

/// Rows of the Processes tab: the sorted flat list, or the tree (`e`) with each name's prefix.
/// With a filter, always flat (the tree would hide matches under parents that do not match).
pub(in crate::ui) fn proc_rows<'a>(st: &State, list: &'a [Proc]) -> Vec<(&'a Proc, String)> {
    if !st.proc_tree || !st.filter.is_empty() {
        return sorted_procs(list, st.proc_table.sort, st.proc_table.reverse, &st.filter)
            .into_iter()
            .map(|p| (p, String::new()))
            .collect();
    }
    tree(list, st.proc_table.sort, st.proc_table.reverse)
}

/// Parent → children tree; siblings in column order. A parent counts only if it was created
/// before the child (its PID may have been reused by a newer process); without a valid parent,
/// the process is a root.
pub(in crate::ui) fn tree(list: &[Proc], sort: ProcSort, reverse: bool) -> Vec<(&Proc, String)> {
    let ordered = sorted_procs(list, sort, reverse, "");
    let by_pid: HashMap<u32, &Proc> = list.iter().map(|p| (p.pid, p)).collect();
    let parent_of = |p: &Proc| -> Option<u32> {
        by_pid
            .get(&p.parent)
            .filter(|q| q.pid != p.pid && q.create <= p.create)
            .map(|q| q.pid)
    };
    let mut children: HashMap<u32, Vec<&Proc>> = HashMap::new();
    let mut roots = Vec::new();
    for p in &ordered {
        match parent_of(p) {
            Some(pp) => children.entry(pp).or_default().push(p),
            None => roots.push(*p),
        }
    }
    let mut out = Vec::with_capacity(list.len());
    // Explicit stack (deep trees do not overflow the call stack): (process, ancestors' indent,
    // is the last sibling).
    let mut stack: Vec<(&Proc, String, bool, bool)> = roots
        .iter()
        .rev()
        .map(|p| (*p, String::new(), false, true))
        .collect();
    while let Some((p, indent, last, root)) = stack.pop() {
        let prefix = if root {
            String::new()
        } else {
            format!("{indent}{}", if last { "╰─ " } else { "├─ " })
        };
        out.push((p, prefix));
        if let Some(kids) = children.get(&p.pid) {
            let child_indent = if root {
                String::new()
            } else {
                format!("{indent}{}", if last { "   " } else { "│  " })
            };
            for (k, c) in kids.iter().enumerate().rev() {
                stack.push((*c, child_indent.clone(), k + 1 == kids.len(), false));
            }
        }
    }
    out
}

pub(super) fn draw_processes(frame: &mut Frame<'_>, area: Rect, st: &mut State) {
    let area = super::cpu_pane(frame, area, st);
    let (table_area, detail_area) = match &st.proc_detail {
        Some(ui) if area.height >= 10 => {
            let dh = proc_detail::drawer_height(ui, area.width, area.height);
            let [top, bot] =
                Layout::vertical([Constraint::Min(4), Constraint::Length(dh)]).areas(area);
            (top, Some(bot))
        }
        _ => (area, None),
    };
    match st.procs.as_deref() {
        Some(Ok(list)) => {
            let rows = proc_rows(st, list);
            // Keep the selected row highlight pinned on the inspected process while the drawer is open.
            if let Some(ui) = &st.proc_detail
                && let Some(idx) = rows
                    .iter()
                    .position(|(p, _)| p.pid == ui.target.pid && p.create == ui.target.create)
            {
                st.proc_table.cursor.select(idx);
            }
            // Socket tables that could not be read: the `Conns` cells turn red and the cause goes to
            // the header (a cell has no room for it).
            let conns_err = st
                .proc_conns_col
                .then(|| st.slow.as_ref().and_then(|s| s.proc_conns.clone()))
                .flatten();
            let mut right = if !st.filter.is_empty() || st.is_filtering() {
                filter_header(rows.len(), list.len(), &st.filter, st.is_filtering())
            } else {
                tr(&format!(
                    "{} processes{}",
                    list.len(),
                    if st.proc_tree { " · tree" } else { "" }
                ))
                .into_owned()
            };
            if let Some(m) = &conns_err {
                right.push_str(&format!(" · {} {m}", tr("connections:")));
            }
            let block = boxed_subject("processes", None, &right);
            let inner = block.inner(table_area);
            frame.render_widget(block, table_area);
            let cols = proc_cols(
                st.proc_user_col,
                st.proc_disk_col,
                st.proc_conns_col,
                st.proc_path_col,
            );
            let game = game_pid(st);
            render_table(
                frame,
                inner,
                &mut st.proc_table,
                &mut st.hits.list,
                &cols,
                &rows,
                |(p, _)| p.pid,
                |(p, prefix)| {
                    let name_style = if Some(p.pid) == game {
                        Style::new().fg(th().game).add_modifier(Modifier::BOLD)
                    } else {
                        Style::new().fg(th().text)
                    };
                    let user_cell = p
                        .short_user()
                        .map_or_else(|| dim("-".into()), |u| plain(printable(u)));
                    let disk_cell = if p.disk_read_total.is_some() {
                        rate(p.disk_rate())
                    } else {
                        dim("-".into())
                    };
                    let conns_cell = match (p.connections, &conns_err) {
                        (_, Some(_)) => (tr("fail").into_owned(), Style::new().fg(th().fail)),
                        (Some(0), None) => dim("0".into()),
                        (Some(n), None) => plain(n.to_string()),
                        (None, None) => dim("-".into()),
                    };
                    vec![
                        dim(p.pid.to_string()),
                        (format!("{prefix}{}", printable(&p.name)), name_style),
                        user_cell,
                        pct_cell(p.cpu),
                        plain(bytes(p.mem)),
                        plain(bytes(p.commit)),
                        plain(p.threads.to_string()),
                        plain(p.handles.to_string()),
                        disk_cell,
                        rate(p.io_read),
                        rate(p.io_write),
                        conns_cell,
                        p.path
                            .as_deref()
                            .map_or_else(|| dim("-".into()), |s| dim(printable(s))),
                    ]
                },
            );
            if let Some(h) = &st.hits.list
                && table_area.width >= 2
            {
                draw_scrollbar(
                    frame,
                    table_area.right() - 1,
                    h.body.y,
                    h.body.height,
                    h.offset,
                    usize::from(h.body.height),
                    h.len,
                );
            }
        }
        other => {
            empty_box(frame, table_area, "processes", other);
        }
    }
    if let (Some(bot), Some(ui)) = (detail_area, st.proc_detail.as_ref()) {
        st.hits.proc_detail = proc_detail::draw_proc_detail_drawer(frame, bot, ui);
    }
}
