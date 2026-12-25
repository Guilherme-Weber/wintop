//! One frame on the terminal: `ratatui`'s text and, over its blank cells, the Sixel images.
//!
//! The images are not in `ratatui`'s buffer, so something has to know which ones are on screen,
//! when they can stay, which to send again and which cells an image left behind. `Presenter` is
//! the only place that does: the event loop says what changed and hands over the drawing.

use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use super::FrameBuf;
use super::sixel::{self, SixelItem};
use crate::terminal::caps::CellPx;

/// The Sixel images on screen. `K` identifies the layout: another one replaces the whole screen.
pub(super) struct Presenter<K> {
    /// Built on the first Sixel frame and dropped when Sixel is off (modal, other symbols).
    encoder: Option<sixel::Encoder>,
    /// The images on screen, with the values they were painted with.
    shown: Vec<SixelItem>,
    /// Theme colors they were painted with.
    palette: Option<[(u8, u8, u8); 5]>,
    layout: Option<K>,
    /// The images must be rebuilt: anything but a text-only redraw (FPS number, clock).
    graphs_dirty: bool,
    /// The terminal lost or rearranged what was on screen.
    repaint: bool,
    // Reused between frames.
    /// Index in `shown` of what each new item matches (`usize::MAX` = changed).
    shown_idx: Vec<usize>,
    changed: Vec<bool>,
    erase_runs: Vec<(u16, u16, u16)>,
}

impl<K> Default for Presenter<K> {
    fn default() -> Self {
        Self {
            encoder: None,
            shown: Vec::new(),
            palette: None,
            layout: None,
            graphs_dirty: true,
            repaint: false,
            shown_idx: Vec::new(),
            changed: Vec::new(),
            erase_runs: Vec::new(),
        }
    }
}

impl<K: Copy + PartialEq> Presenter<K> {
    /// With `yes`, the next frame builds the graphs again. Without a call since the last frame,
    /// only text changed and the images stay.
    pub(super) fn graphs_changed(&mut self, yes: bool) {
        self.graphs_dirty |= yes;
    }

    /// The next frame repaints the whole screen (resized or restored window).
    pub(super) fn repaint(&mut self) {
        self.repaint = true;
        self.graphs_dirty = true;
    }

    /// Draws a frame into `out` (nothing reaches the console here). `cell`: size of a terminal
    /// cell when the graphs go as Sixel images, `None` when they go as characters. `view` may run
    /// twice.
    pub(super) fn frame<W: std::io::Write>(
        &mut self,
        terminal: &mut Terminal<CrosstermBackend<W>>,
        out: &FrameBuf,
        layout: K,
        cell: Option<CellPx>,
        mut view: impl FnMut(&mut Frame<'_>),
    ) -> std::io::Result<()> {
        // Only a major transition (leaving Sixel, resize, another tab/zoom/drawer/sensors view)
        // clears the whole screen, inside the synchronized update; a smaller shift only erases the
        // blank cells an image left.
        let switched = self.layout.is_some_and(|k| k != layout);
        let repaint = std::mem::take(&mut self.repaint);
        if cell.is_none() {
            self.encoder = None;
        }
        if !self.shown.is_empty() && (cell.is_none() || repaint || switched) {
            let _ = terminal.clear();
            self.shown.clear();
            self.palette = None;
        }
        // Text-only redraw over unchanged graphs: no Sixel item is built, compared or encoded.
        let keep = cell.is_some()
            && !self.graphs_dirty
            && !self.shown.is_empty()
            && self.palette == Some(sixel::palette_signature());
        if keep {
            sixel::begin_frame_keep_existing();
            let drawn = terminal.draw(&mut view).map(|_| ());
            // A text line that came or went moved a graph: draw again, with the images, in the
            // same frame (the second pass only adds what the first one left out).
            if sixel::kept_layout_matches(&self.shown) || drawn.is_err() {
                return drawn;
            }
        }
        self.erase_runs.clear();
        let mut items = Vec::new();
        let height = terminal
            .draw(|f| {
                sixel::begin_frame(cell.is_some());
                view(f);
                items = sixel::take_items();
                if !self.shown.is_empty() {
                    collect_vacated_runs(&self.shown, &items, f.buffer_mut(), &mut self.erase_runs);
                }
            })?
            .area
            .height;
        if let Some(cell) = cell {
            self.send(items, &mut out.borrow_mut(), cell, height);
        }
        self.layout = Some(layout);
        self.graphs_dirty = false;
        Ok(())
    }

    /// Encodes the items that are not on screen yet, and erases the cells left behind.
    fn send(&mut self, mut items: Vec<SixelItem>, out: &mut Vec<u8>, cell: CellPx, height: u16) {
        let palette = sixel::palette_signature();
        let all = self.shown.is_empty() || self.palette != Some(palette);
        let encoder = self.encoder.get_or_insert_with(sixel::Encoder::default);
        if all {
            encoder.reset_cache();
        }
        self.changed.clear();
        self.changed.reserve(items.len());
        self.shown_idx.clear();
        // A widget that went away is forgotten, so it is drawn whole when it returns.
        let mut any = !self.erase_runs.is_empty() || items.len() != self.shown.len();
        for (idx, item) in items.iter().enumerate() {
            let same = |p: &SixelItem| sixel::visually_equal(p, item, cell);
            let shown = if all {
                None
            } else if self.shown.get(idx).is_some_and(same) {
                Some(idx)
            } else {
                self.shown.iter().position(same)
            };
            any |= shown.is_none();
            self.changed.push(shown.is_none());
            self.shown_idx.push(shown.unwrap_or(usize::MAX));
        }
        if !any {
            return;
        }
        encoder.encode_frame_into(out, &items, &self.changed, &self.erase_runs, cell, height);
        // Items not resent keep the values that are on screen.
        for (item, &i) in items.iter_mut().zip(&self.shown_idx) {
            if let Some(shown) = self.shown.get(i) {
                sixel::keep_shown(item, shown);
            }
        }
        self.shown = items;
        self.palette = Some(palette);
    }
}

/// Collects contiguous horizontal `(x, y, width)` runs of cells that previously held Sixel
/// graphics (`prev_items`), are no longer covered by any current Sixel rect (`cur_items`), AND
/// were left as unstyled spaces in `buf` (so `ratatui`'s diff skipped writing them).
///
/// The bottom text row of a rect that was not on screen before counts as uncovered: an image is
/// floored to whole 6-pixel bands, so it leaves the last pixels of that row as they were.
pub(super) fn collect_vacated_runs(
    prev_items: &[SixelItem],
    cur_items: &[SixelItem],
    buf: &ratatui::buffer::Buffer,
    out: &mut Vec<(u16, u16, u16)>,
) {
    out.clear();
    let covered = |x: u16, y: u16| {
        cur_items.iter().any(|it| {
            let r = it.rect();
            r.contains((x, y).into())
                && (y + 1 < r.bottom() || prev_items.iter().any(|p| p.rect() == r))
        })
    };
    let area = buf.area;
    let is_default_blank = |c: &ratatui::buffer::Cell| {
        c.symbol() == " "
            && c.fg == ratatui::style::Color::Reset
            && c.bg == ratatui::style::Color::Reset
            && c.modifier.is_empty()
    };
    for prev in prev_items {
        // Fast path: skip rects that still exist unchanged in `cur_items`.
        if cur_items.iter().any(|it| it.rect() == prev.rect()) {
            continue;
        }
        let r = prev.rect().intersection(area);
        for y in r.top()..r.bottom() {
            let mut x = r.left();
            while x < r.right() {
                if !covered(x, y)
                    && let Some(cell) = buf.cell((x, y))
                    && is_default_blank(cell)
                {
                    let start = x;
                    x += 1;
                    while x < r.right()
                        && !covered(x, y)
                        && let Some(c) = buf.cell((x, y))
                        && is_default_blank(c)
                    {
                        x += 1;
                    }
                    out.push((start, y, x - start));
                } else {
                    x += 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use proptest::prelude::*;
    use ratatui::layout::Rect;
    use ratatui::{TerminalOptions, Viewport};

    use super::*;
    use crate::ui::sixel::properties::{H, Screen, W};
    use crate::ui::widgets::{Graph, GraphColor, Meter};

    const CELL: CellPx = CellPx {
        width: 10,
        height: 20,
    };

    struct Sink(FrameBuf);

    impl std::io::Write for Sink {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// What one frame shows: text lines, then a graph and a meter under them.
    #[derive(Clone, Debug)]
    struct Shot {
        lines: u16,
        label: u8,
        rows: u16,
        samples: Vec<f32>,
        meter: Option<f64>,
    }

    impl Shot {
        fn draw(&self, f: &mut Frame<'_>) {
            for y in 0..self.lines {
                let text = format!("line {y} of label {}", self.label);
                f.render_widget(text.as_str(), Rect::new(1, y, 30, 1));
            }
            let graph = Rect::new(2, self.lines, 20, self.rows);
            f.render_widget(Graph::new(&self.samples, GraphColor::Height), graph);
            if let Some(value) = self.meter {
                let at = Rect::new(4, graph.bottom() + 1, 12, 1);
                f.render_widget(Meter { value }, at);
            }
        }
    }

    /// A presenter and the terminal it writes to.
    struct Rig {
        presenter: Presenter<u8>,
        terminal: Terminal<CrosstermBackend<Sink>>,
        out: FrameBuf,
        screen: Screen,
        /// Times the view ran in the last frame, and the images it sent.
        ran: usize,
        images: usize,
    }

    impl Rig {
        fn new() -> Self {
            let out: FrameBuf = Rc::new(RefCell::new(Vec::new()));
            let viewport = Viewport::Fixed(Rect::new(0, 0, W as u16, H as u16));
            let backend = CrosstermBackend::new(Sink(Rc::clone(&out)));
            Self {
                presenter: Presenter::default(),
                terminal: Terminal::with_options(backend, TerminalOptions { viewport })
                    .expect("terminal"),
                out,
                screen: Screen::new(CELL),
                ran: 0,
                images: 0,
            }
        }

        fn frame(&mut self, shot: &Shot, layout: u8, sixel: bool) {
            let mut ran = 0;
            let cell = sixel.then_some(CELL);
            self.presenter
                .frame(&mut self.terminal, &self.out, layout, cell, |f| {
                    ran += 1;
                    shot.draw(f);
                })
                .expect("frame");
            self.ran = ran;
            let bytes = std::mem::take(&mut *self.out.borrow_mut());
            self.images = feed(&mut self.screen, &bytes);
        }
    }

    /// Applies what a terminal receives: a character erases the pixels of its cell, a clear those
    /// from the cursor on, and an image paints. Returns the number of images.
    fn feed(screen: &mut Screen, data: &[u8]) -> usize {
        let (mut i, mut row, mut col, mut images) = (0, 0, 0, 0);
        while i < data.len() {
            if data[i..].starts_with(b"\x1bP") {
                let end = i + 2 + data[i + 2..].iter().position(|&b| b == 0x1b).expect("ST") + 2;
                let mut image = format!("\x1b[{};{}H", row + 1, col + 1).into_bytes();
                image.extend_from_slice(&data[i..end]);
                screen.apply(&image);
                images += 1;
                i = end;
            } else if data[i..].starts_with(b"\x1b[") {
                let from = i + 2;
                let len = data[from..].iter().position(|b| (0x40..=0x7e).contains(b));
                let end = from + len.expect("final byte");
                let args = std::str::from_utf8(&data[from..end]).expect("ASCII");
                let mut args = args.split(';').map(|a| a.parse::<usize>().unwrap_or(0));
                match data[end] {
                    b'H' => {
                        row = args.next().unwrap_or(1).max(1) - 1;
                        col = args.next().unwrap_or(1).max(1) - 1;
                    }
                    b'J' => match args.next() {
                        Some(2) => screen.erase(0, W * H),
                        Some(0) | None => screen.erase(row * W + col, W * H),
                        other => panic!("clear {other:?}"),
                    },
                    b'm' | b'h' | b'l' => {}
                    other => panic!("CSI {}", char::from(other)),
                }
                i = end + 1;
            } else {
                // One cell per character (no wide ones here); skip UTF-8 continuation bytes.
                if data[i] & 0xc0 != 0x80 {
                    screen.erase(row * W + col, row * W + col + 1);
                    col += 1;
                }
                i += 1;
            }
        }
        images
    }

    fn shot() -> Shot {
        Shot {
            lines: 2,
            label: 0,
            rows: 4,
            samples: vec![0.2, 0.9, 0.5, 0.7],
            meter: Some(0.5),
        }
    }

    #[test]
    fn sends_only_what_each_transition_needs() {
        let mut rig = Rig::new();
        let mut s = shot();
        rig.frame(&s, 0, true);
        assert_eq!((rig.ran, rig.images), (1, 2), "first frame");

        // Text only: the images stay and are not even built.
        s.label = 1;
        rig.frame(&s, 0, true);
        assert_eq!((rig.ran, rig.images), (1, 0), "text only");

        // Text only, but a line pushed the graphs down.
        s.lines = 3;
        rig.frame(&s, 0, true);
        assert_eq!((rig.ran, rig.images), (2, 2), "moved graphs");

        // New data with the same values, then one graph that changed.
        rig.presenter.graphs_changed(true);
        rig.frame(&s, 0, true);
        assert_eq!((rig.ran, rig.images), (1, 0), "same values");
        s.meter = Some(0.8);
        rig.presenter.graphs_changed(true);
        rig.frame(&s, 0, true);
        assert_eq!(rig.images, 1, "one graph changed");

        // Another layout and a resize paint everything again.
        rig.frame(&s, 1, true);
        assert_eq!(rig.images, 2, "layout");
        rig.presenter.repaint();
        rig.frame(&s, 1, true);
        assert_eq!(rig.images, 2, "resize");

        // Sixel off (a modal): no image, no encoder in memory; back on, everything is sent.
        rig.frame(&s, 1, false);
        assert_eq!(rig.images, 0, "off");
        assert!(rig.presenter.encoder.is_none() && rig.presenter.shown.is_empty());
        rig.frame(&s, 1, true);
        assert_eq!(rig.images, 2, "on again");
    }

    #[derive(Clone, Debug)]
    struct Step {
        lines: u16,
        label: u8,
        /// New graph contents (`None` = a text-only redraw).
        graphs: Option<(u16, Vec<f32>, Option<f64>)>,
        layout: u8,
        sixel: bool,
        repaint: bool,
    }

    fn step() -> impl Strategy<Value = Step> {
        let tenth = |n: u8| f32::from(n) / 10.0;
        let samples = prop::collection::vec((0..=10u8).prop_map(tenth), 0..50);
        let meter = prop::option::of((0..=10u8).prop_map(|n| f64::from(n) / 10.0));
        (
            0..4u16,
            0..3u8,
            prop::option::of((1..8u16, samples, meter)),
            prop_oneof![6 => Just(0u8), 1 => Just(1)],
            prop::bool::weighted(0.85),
            prop::bool::weighted(0.1),
        )
            .prop_map(|(lines, label, graphs, layout, sixel, repaint)| Step {
                lines,
                label,
                graphs,
                layout,
                sixel,
                repaint,
            })
    }

    proptest! {
        /// Whatever came before, a frame leaves on screen the same pixels as drawing it on an
        /// empty terminal.
        #[test]
        fn every_frame_matches_a_first_frame(steps in prop::collection::vec(step(), 1..8)) {
            let mut rig = Rig::new();
            let mut s = shot();
            for step in steps {
                (s.lines, s.label) = (step.lines, step.label);
                if let Some((rows, samples, meter)) = step.graphs.clone() {
                    (s.rows, s.samples, s.meter) = (rows, samples, meter);
                    rig.presenter.graphs_changed(true);
                }
                if step.repaint {
                    rig.presenter.repaint();
                }
                rig.frame(&s, step.layout, step.sixel);
                let mut fresh = Rig::new();
                fresh.frame(&s, step.layout, step.sixel);
                prop_assert!(rig.screen == fresh.screen, "stale pixels after {step:?}");
            }
        }
    }
}
