//! What the docked detail drawers (Processes and GPU tabs) share: the frame with its `[× close]`
//! button, the two panes, the label column, the `Path` row and the pair of live mini-graphs.
//! Each drawer keeps only its own rows.

use std::collections::VecDeque;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};

use super::{line, text, v_divider};
use crate::i18n::tr;
use crate::ui::theme::th;
use crate::ui::widgets::{Graph, GraphColor};
use crate::win::printable;

/// Maximum samples kept in the mini-graphs of the process on screen.
const MINI_HISTORY: usize = 120;

/// The last `MINI_HISTORY` samples of a mini-graph, kept while the drawer is open.
#[derive(Clone, Debug, PartialEq)]
pub struct MiniHistory(VecDeque<f64>);

impl MiniHistory {
    pub fn new(first: f64) -> Self {
        let mut h = VecDeque::with_capacity(MINI_HISTORY);
        h.push_back(first);
        Self(h)
    }

    pub fn push(&mut self, v: f64) {
        if self.0.len() == MINI_HISTORY {
            self.0.pop_front();
        }
        self.0.push_back(v);
        self.0.make_contiguous();
    }

    /// Oldest first.
    pub fn samples(&self) -> &[f64] {
        self.0.as_slices().0
    }
}

/// The last `MINI_HISTORY` values of a mini-graph scaled to 0..=1 by `max_v` (at least 1), in a
/// stack buffer: `(buffer, used length)`.
fn mini_samples(data: &[f64], max_v: f64) -> ([f32; MINI_HISTORY], usize) {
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

/// `s` cut to `max_w` terminal columns, with `…` when something was left out.
pub(super) fn truncate_cells(s: &str, max_w: usize) -> String {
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

/// Minimum inner width to split the docked detail drawer into text (left) + tall live graphs (right).
pub(super) const SIDE_BY_SIDE_MIN_W: u16 = 100;

/// Splits a drawer's inner content region (above the footer row) into `(left_info, right_graphs)`
/// when wide enough, drawing the vertical divider between them.
fn split_panes(frame: &mut Frame<'_>, inner: Rect, content_h: u16) -> (Rect, Option<Rect>) {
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
fn right_graph(frame: &mut Frame<'_>, area: Rect, g: MiniGraph<'_>) {
    if area.width < 8 || area.height < 2 {
        return;
    }
    let head = vec![
        Span::raw(" "),
        Span::styled(g.title, Style::new().fg(th().label)),
        Span::raw("  "),
        g.live,
    ];
    line(frame, head, area.x, area.y, area.width, area);
    let g_rect = Rect::new(
        area.x + 1,
        area.y + 1,
        area.width.saturating_sub(2),
        area.height - 1,
    );
    if g_rect.width >= 4 && g_rect.height >= 1 {
        let (norm, n) = mini_samples(g.data, g.max);
        frame.render_widget(Graph::new(&norm[..n], g.color), g_rect);
    }
}

/// Builds a rounded panel border with a left `"Title · subject"` header and a clickable
/// `[× close]` button on the top-right border, returning `(block, close_btn_rect)`.
fn drawer_block(title: &str, subject: &str, area: Rect) -> (Block<'static>, Option<Rect>) {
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

/// One of the two live graphs of a drawer.
pub(super) struct MiniGraph<'a> {
    pub title: &'static str,
    /// Current value, shown in the title of the wide layout.
    pub live: Span<'static>,
    pub data: &'a [f64],
    /// Top of the scale.
    pub max: f64,
    pub color: GraphColor,
}

/// A drawer being drawn: its frame is on screen and the rows go in `left`, one per line.
pub(super) struct Drawer {
    pub close_btn: Option<Rect>,
    /// Inside the border, footer included.
    inner: Rect,
    /// Rows of text, above the footer.
    pub left: Rect,
    /// Graphs column, when the drawer is wide enough.
    right: Option<Rect>,
    label_w: usize,
}

impl Drawer {
    /// Draws the border and the title. `labels`: every row label of the drawer (the column is as
    /// wide as the longest one).
    pub(super) fn open(
        frame: &mut Frame<'_>,
        area: Rect,
        title: &str,
        subject: &str,
        labels: &[&str],
    ) -> Self {
        let (block, close_btn) = drawer_block(title, subject, area);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let mut d = Self {
            close_btn,
            inner,
            left: inner,
            right: None,
            label_w: 0,
        };
        if d.has_room() {
            (d.left, d.right) = split_panes(frame, inner, d.footer_y().saturating_sub(inner.y));
            d.label_w = labels
                .iter()
                .map(|k| Span::raw(tr(k).as_ref()).width())
                .max()
                .unwrap_or(8)
                + 1;
        }
        d
    }

    /// Whether anything fits besides the border.
    pub(super) fn has_room(&self) -> bool {
        self.inner.height >= 4 && self.inner.width >= 30
    }

    pub(super) fn footer_y(&self) -> u16 {
        self.inner.bottom().saturating_sub(1)
    }

    /// The graphs have a column of their own instead of the last rows.
    pub(super) fn side_by_side(&self) -> bool {
        self.right.is_some()
    }

    /// Column where the values start, from the left of the row.
    pub(super) fn value_x(&self) -> usize {
        self.label_w + 2
    }

    /// Terminal columns available for a value.
    pub(super) fn value_w(&self) -> usize {
        usize::from(self.left.width).saturating_sub(self.value_x() + 1)
    }

    /// The label of a row, padded to the label column.
    pub(super) fn label(&self, name: &str) -> Span<'static> {
        let t = tr(name);
        let pad = self.label_w.saturating_sub(Span::raw(t.as_ref()).width());
        Span::styled(format!(" {t}{:pad$} ", ""), Style::new().fg(th().label))
    }

    /// `Path` row with its `[o] open` button; returns the button's area.
    pub(super) fn path_row(
        &self,
        frame: &mut Frame<'_>,
        y: u16,
        path: &DetailPath,
    ) -> Option<Rect> {
        let left = self.left;
        let prefix_w = self.value_x();
        let val_max = self.value_w();
        let mut open_btn = None;
        let btn_txt = format!("[o] {}", tr("open"));
        let btn_w = Span::raw(btn_txt.as_str()).width();
        let avail = val_max.saturating_sub(btn_w + 2);
        let (path_span, path_w) = match path {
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
        let mut spans = vec![self.label("Path"), path_span];
        if usize::from(left.width) > prefix_w + path_w + btn_w + 2 {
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
        open_btn
    }

    /// The two graphs in the short layout: side by side from row `y` to the footer.
    fn stacked_graphs(&self, frame: &mut Frame<'_>, y: u16, graphs: [MiniGraph<'_>; 2]) {
        let height = (self.footer_y().saturating_sub(y)).min(2);
        let area = Rect::new(
            self.left.x + 1,
            y,
            self.left.width.saturating_sub(2),
            height,
        );
        let [a, _, b] = Layout::horizontal([
            Constraint::Percentage(48),
            Constraint::Length(2),
            Constraint::Percentage(48),
        ])
        .areas(area);
        for (col, g) in [a, b].into_iter().zip(graphs) {
            let lbl = format!("{} ", g.title);
            let lw = Span::raw(lbl.as_str()).width() as u16;
            if col.width <= lw + 4 {
                continue;
            }
            line(
                frame,
                vec![Span::styled(lbl, Style::new().fg(th().label))],
                col.x,
                col.y,
                lw,
                col,
            );
            let rect = Rect::new(col.x + lw, col.y, col.width - lw, col.height);
            let (norm, n) = mini_samples(g.data, g.max);
            frame.render_widget(Graph::new(&norm[..n], g.color), rect);
        }
    }

    /// The two live graphs: in their own column, or below the text (which ended before row `y`)
    /// when at least `min_rows` are left there.
    pub(super) fn graphs(
        &self,
        frame: &mut Frame<'_>,
        y: u16,
        min_rows: u16,
        graphs: [MiniGraph<'_>; 2],
    ) {
        let Some(right) = self.right else {
            if y + min_rows <= self.footer_y() {
                self.stacked_graphs(frame, y, graphs);
            }
            return;
        };
        let top_h = right.height / 2;
        let bot_h = right.height.saturating_sub(top_h);
        let [top, bottom] = graphs;
        right_graph(frame, Rect::new(right.x, right.y, right.width, top_h), top);
        right_graph(
            frame,
            Rect::new(right.x, right.y + top_h, right.width, bot_h),
            bottom,
        );
    }

    /// Shortcuts on the last row.
    pub(super) fn footer(&self, frame: &mut Frame<'_>, hints: Vec<Span<'static>>) {
        if self.footer_y() < self.inner.bottom() {
            frame.render_widget(
                Paragraph::new(Line::from(hints)),
                Rect::new(self.inner.x, self.footer_y(), self.inner.width, 1),
            );
        }
    }
}
