//! Processes tab: the CPU + memory box on top when there is room, then a btop-style table (sort
//! by column with ←→, `i` inverts, `/` filters, `e` shows the parent → children tree) from
//! `SystemProcessInformation`.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};

use super::net::net_rate;
use super::proc_detail;
use super::table::{
    Col, Column, NameFilter, cmp_name_ascii, col, col_center, dim, draw_scrollbar, fill,
    filter_header, flex, game_pid, pct_cell, plain, rate, render_table,
};
use super::{State, boxed_subject, empty_box};
use crate::config::Prefs;
use crate::fmt::bytes;
use crate::i18n::tr;
use crate::model::{Metric, Proc};
use crate::ui::theme::th;
use crate::win::{printable, printable_cow};

/// Columns of the Processes tab (←→ walks the table order).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProcCol {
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
    NetIn,
    NetOut,
    Conns,
    Path,
}

impl Column for ProcCol {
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
        Self::NetIn,
        Self::NetOut,
        Self::Conns,
        Self::Path,
    ];

    fn natural_desc(self) -> bool {
        !matches!(self, Self::Pid | Self::Name | Self::User | Self::Path)
    }
}

impl ProcCol {
    /// Whether the column is on screen (the optional ones follow the preferences).
    pub(super) fn shown(self, p: &Prefs) -> bool {
        match self {
            Self::User => p.proc_user_col,
            Self::Disk => p.proc_disk_col,
            Self::NetIn | Self::NetOut => p.proc_net_cols,
            Self::Conns => p.proc_conns_col,
            Self::Path => p.proc_path_col,
            _ => true,
        }
    }

    fn col(self) -> Col {
        match self {
            Self::Pid => col("PID", 7, true, 0),
            Self::Name => flex("Name", 16),
            Self::User => col("User", 16, false, 5),
            Self::Cpu => col_center("CPU%", 6, 0),
            Self::Mem => col_center("Memory", 10, 0),
            Self::Commit => col_center("Commit", 10, 4),
            Self::Threads => col("Threads", 8, true, 3),
            Self::Handles => col("Handles", 8, true, 6),
            Self::Disk => col_center("Disk", 11, 1),
            Self::Read => col_center("Read", 11, 2),
            Self::Write => col_center("Write", 11, 3),
            Self::NetIn => col_center("Net in", 11, 1),
            Self::NetOut => col_center("Net out", 11, 1),
            Self::Conns => col_center("Conns", 7, 5),
            Self::Path => fill("Path", 20, 7),
        }
    }
}

/// Network rates for sorting (0 without a reading).
fn net_of(p: &Proc) -> (f64, f64) {
    p.net.unwrap_or_default()
}

/// Filtered and sorted list, as indexes into `list`.
fn sorted_procs(list: &[Proc], sort: ProcCol, reverse: bool, filter: &str) -> Vec<u32> {
    let f = NameFilter::new(filter);
    let mut v: Vec<u32> = (0..list.len() as u32)
        .filter(|&i| {
            let p = &list[i as usize];
            f.matches(&p.name, p.pid)
        })
        .collect();
    let desc = sort.natural_desc() != reverse;
    v.sort_by(|&a, &b| {
        let (a, b) = (&list[a as usize], &list[b as usize]);
        let o = match sort {
            ProcCol::Pid => a.pid.cmp(&b.pid),
            ProcCol::Name => cmp_name_ascii(&a.name, &b.name),
            ProcCol::User => {
                cmp_name_ascii(a.short_user().unwrap_or(""), b.short_user().unwrap_or(""))
            }
            ProcCol::Cpu => a.cpu.total_cmp(&b.cpu),
            ProcCol::Mem => a.mem.cmp(&b.mem),
            ProcCol::Commit => a.commit.cmp(&b.commit),
            ProcCol::Threads => a.threads.cmp(&b.threads),
            ProcCol::Handles => a.handles.cmp(&b.handles),
            ProcCol::Disk => a.disk_rate().total_cmp(&b.disk_rate()),
            ProcCol::Read => a.io_read.total_cmp(&b.io_read),
            ProcCol::Write => a.io_write.total_cmp(&b.io_write),
            ProcCol::NetIn => net_of(a).0.total_cmp(&net_of(b).0),
            ProcCol::NetOut => net_of(a).1.total_cmp(&net_of(b).1),
            ProcCol::Conns => a.connections.unwrap_or(0).cmp(&b.connections.unwrap_or(0)),
            ProcCol::Path => cmp_name_ascii(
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

/// A row of the Processes table: index into the process list and, in the tree view, the row of
/// its parent (`None` = root) and whether it is the last of its siblings. The tree prefix is
/// drawn from these only for the visible rows (`push_tree_prefix`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) struct ProcRow {
    pub idx: u32,
    parent: Option<u32>,
    last: bool,
}

impl ProcRow {
    fn flat(idx: u32) -> Self {
        Self {
            idx,
            parent: None,
            last: false,
        }
    }
}

/// Rows of the Processes tab: the sorted flat list, or the tree (`e`). With a filter, always
/// flat (the tree would hide matches under parents that do not match).
pub(in crate::ui) fn proc_rows(st: &State, list: &[Proc]) -> Vec<ProcRow> {
    let (sort, reverse) = (st.proc_table.sort, st.proc_table.reverse);
    if !st.proc_tree || !st.filter.is_empty() {
        return sorted_procs(list, sort, reverse, &st.filter)
            .into_iter()
            .map(ProcRow::flat)
            .collect();
    }
    tree_rows(list, sort, reverse)
}

/// Last rows built by `draw_processes`, reused while the list (the same snapshot: a `Weak` keeps
/// its address from being reused), sort, tree mode and filter stay the same.
#[derive(Default)]
pub(in crate::ui) struct RowCache {
    key: Option<RowKey>,
    rows: Vec<ProcRow>,
}

struct RowKey {
    list: Weak<Metric<Vec<Proc>>>,
    order: (ProcCol, bool, bool),
    filter: String,
}

impl RowCache {
    fn rows(&mut self, st: &State, procs: &Arc<Metric<Vec<Proc>>>, list: &[Proc]) -> &[ProcRow] {
        let order = (st.proc_table.sort, st.proc_table.reverse, st.proc_tree);
        let fresh = self.key.as_ref().is_some_and(|k| {
            std::ptr::eq(k.list.as_ptr(), Arc::as_ptr(procs))
                && k.order == order
                && k.filter == st.filter
        });
        if !fresh {
            self.rows = proc_rows(st, list);
            self.key = Some(RowKey {
                list: Arc::downgrade(procs),
                order,
                filter: st.filter.clone(),
            });
        }
        &self.rows
    }
}

/// Parent → children tree; siblings in column order. A parent counts only if it was created
/// before the child (its PID may have been reused by a newer process); without a valid parent,
/// the process is a root.
fn tree_rows(list: &[Proc], sort: ProcCol, reverse: bool) -> Vec<ProcRow> {
    let ordered = sorted_procs(list, sort, reverse, "");
    let mut by_pid: HashMap<u32, u32> = HashMap::with_capacity(list.len());
    by_pid.extend((0..list.len() as u32).map(|i| (list[i as usize].pid, i)));
    let parent_of = |p: &Proc| -> Option<u32> {
        by_pid.get(&p.parent).copied().filter(|&q| {
            let q = &list[q as usize];
            q.pid != p.pid && q.create <= p.create
        })
    };
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut roots = Vec::new();
    for &i in &ordered {
        match parent_of(&list[i as usize]) {
            Some(pi) => children.entry(pi).or_default().push(i),
            None => roots.push(i),
        }
    }
    let mut out = Vec::with_capacity(list.len());
    // Explicit stack (deep trees do not overflow the call stack): (process, parent's row, is the
    // last sibling).
    let mut stack: Vec<(u32, Option<u32>, bool)> =
        roots.iter().rev().map(|&i| (i, None, false)).collect();
    while let Some((idx, parent, last)) = stack.pop() {
        let row = out.len() as u32;
        out.push(ProcRow { idx, parent, last });
        if let Some(kids) = children.get(&idx) {
            for (k, &c) in kids.iter().enumerate().rev() {
                stack.push((c, Some(row), k + 1 == kids.len()));
            }
        }
    }
    out
}

/// Appends the tree prefix of row `i` (`"   ├─ "`): one segment per ancestor below the root
/// (blank under a last sibling, `│` otherwise) and the row's own branch. Roots have none.
fn push_tree_prefix(rows: &[ProcRow], i: usize, out: &mut String) {
    let up = |mut r: usize, n: usize| {
        for _ in 0..n {
            r = rows[r].parent.map_or(r, |p| p as usize);
        }
        r
    };
    let mut depth = 0;
    let mut r = i;
    while let Some(p) = rows[r].parent {
        depth += 1;
        r = p as usize;
    }
    for level in 1..depth {
        out.push_str(if rows[up(i, depth - level)].last {
            "   "
        } else {
            "│  "
        });
    }
    if depth > 0 {
        out.push_str(if rows[i].last { "╰─ " } else { "├─ " });
    }
}

/// The tree with each name's prefix (pure helper for the tests).
#[cfg(test)]
pub(in crate::ui) fn tree(list: &[Proc], sort: ProcCol, reverse: bool) -> Vec<(&Proc, String)> {
    let rows = tree_rows(list, sort, reverse);
    (0..rows.len())
        .map(|i| {
            let mut prefix = String::new();
            push_tree_prefix(&rows, i, &mut prefix);
            (&list[rows[i].idx as usize], prefix)
        })
        .collect()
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
    st.sync_columns();
    let procs = st.procs.clone();
    match procs.as_ref().map(|a| (a, a.as_ref())) {
        Some((arc, Ok(list))) => {
            let mut cache = std::mem::take(&mut st.proc_rows_cache);
            let rows = cache.rows(st, arc, list);
            // Keep the selected row highlight pinned on the inspected process while the drawer is open.
            if let Some(ui) = &st.proc_detail
                && let Some(idx) = rows.iter().position(|r| {
                    let p = &list[r.idx as usize];
                    p.pid == ui.target.pid && p.create == ui.target.create
                })
            {
                st.proc_table.cursor.select(idx);
            }
            // Socket tables that could not be read: the `Conns` cells turn red and the cause goes to
            // the header (a cell has no room for it).
            let conns_err = st
                .prefs
                .proc_conns_col
                .then(|| {
                    st.slow
                        .as_ref()?
                        .proc_conns
                        .as_ref()?
                        .as_ref()
                        .err()
                        .cloned()
                })
                .flatten();
            // The ETW network session: same treatment.
            let net_err = st
                .prefs
                .proc_net_cols
                .then(|| st.slow.as_ref()?.proc_net.as_ref()?.as_ref().err().cloned())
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
            if let Some(m) = &net_err {
                right.push_str(&format!(" · {} {m}", tr("network:")));
            }
            let block = boxed_subject("processes", None, &right);
            let inner = block.inner(table_area);
            frame.render_widget(block, table_area);
            let layout = st.proc_table.layout(inner.width, ProcCol::col);
            let game = game_pid(st);
            let net_bytes = st.prefs.net_bytes;
            render_table(
                frame,
                inner,
                &mut st.proc_table,
                &mut st.hits.list,
                &layout,
                rows,
                |r| list[r.idx as usize].pid,
                // Only the visible columns are formatted.
                |row, r, c| {
                    let p = &list[r.idx as usize];
                    match c {
                        ProcCol::Pid => dim(p.pid.to_string()),
                        ProcCol::Name => {
                            let name_style = if Some(p.pid) == game {
                                Style::new().fg(th().game).add_modifier(Modifier::BOLD)
                            } else {
                                Style::new().fg(th().text)
                            };
                            let name = printable_cow(&p.name);
                            let mut s = String::with_capacity(name.len() + 16);
                            push_tree_prefix(rows, row, &mut s);
                            s.push_str(&name);
                            (s, name_style)
                        }
                        ProcCol::User => p
                            .short_user()
                            .map_or_else(|| dim("-".into()), |u| plain(printable(u))),
                        ProcCol::Cpu => pct_cell(p.cpu),
                        ProcCol::Mem => plain(bytes(p.mem)),
                        ProcCol::Commit => plain(bytes(p.commit)),
                        ProcCol::Threads => plain(p.threads.to_string()),
                        ProcCol::Handles => plain(p.handles.to_string()),
                        ProcCol::Disk if p.disk_read_total.is_some() => rate(p.disk_rate()),
                        ProcCol::Disk => dim("-".into()),
                        ProcCol::Read => rate(p.io_read),
                        ProcCol::Write => rate(p.io_write),
                        ProcCol::NetIn | ProcCol::NetOut => match (p.net, &net_err) {
                            (_, Some(_)) => (tr("fail").into_owned(), Style::new().fg(th().fail)),
                            (Some((received, sent)), None) => {
                                match if c == ProcCol::NetIn { received } else { sent } {
                                    v if v < 1.0 => dim("0".into()),
                                    v => plain(net_rate(net_bytes, v * 8.0)),
                                }
                            }
                            (None, None) => dim("-".into()),
                        },
                        ProcCol::Conns => match (p.connections, &conns_err) {
                            (_, Some(_)) => (tr("fail").into_owned(), Style::new().fg(th().fail)),
                            (Some(0), None) => dim("0".into()),
                            (Some(n), None) => plain(n.to_string()),
                            (None, None) => dim("-".into()),
                        },
                        ProcCol::Path => p
                            .path
                            .as_deref()
                            .map_or_else(|| dim("-".into()), |s| dim(printable(s))),
                    }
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
            st.proc_rows_cache = cache;
        }
        _ => empty_box(frame, table_area, "processes", procs.as_deref()),
    }
    if let (Some(bot), Some(ui)) = (detail_area, st.proc_detail.as_ref()) {
        st.hits.proc_detail = proc_detail::draw_proc_detail_drawer(frame, bot, ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_cache_is_reused_and_follows_sort_filter_and_new_lists() {
        let mut st = crate::ui::tests::tab_state(super::super::Tab::Processes);
        let procs = st.procs.clone().expect("process list");
        let list = procs.as_ref().as_ref().expect("ok list");
        let mut cache = RowCache::default();
        assert_eq!(cache.rows(&st, &procs, list), proc_rows(&st, list));
        let first = cache.rows.as_ptr();
        // Same inputs: the same rows, not rebuilt.
        let _ = cache.rows(&st, &procs, list);
        assert_eq!(cache.rows.as_ptr(), first);

        st.proc_table.sort = ProcCol::Name;
        assert_eq!(cache.rows(&st, &procs, list), proc_rows(&st, list));
        st.proc_tree = true;
        assert_eq!(cache.rows(&st, &procs, list), proc_rows(&st, list));
        st.filter = "svc".into();
        assert_eq!(cache.rows(&st, &procs, list), proc_rows(&st, list));

        // A new snapshot is a new list, even while the old one is still alive.
        let mut shorter = list.clone();
        shorter.pop();
        let newer = Arc::new(Ok(shorter));
        let new_list = newer.as_ref().as_ref().expect("ok list");
        assert_eq!(cache.rows(&st, &newer, new_list), proc_rows(&st, new_list));
    }

    #[test]
    fn tree_prefixes_of_visible_rows_do_not_allocate() {
        let st = crate::ui::tests::tab_state(super::super::Tab::Processes);
        let list = st.procs.as_deref().expect("list").as_ref().expect("ok");
        let rows = tree_rows(list, ProcCol::Cpu, false);
        assert!(
            rows.iter().any(|r| r.parent.is_some()),
            "fixture has a tree"
        );
        let mut s = String::with_capacity(256);
        let ((), n) = crate::alloc_count::allocations(|| {
            for i in 0..rows.len() {
                s.clear();
                push_tree_prefix(&rows, i, &mut s);
            }
        });
        assert_eq!(n, 0);
    }
}
