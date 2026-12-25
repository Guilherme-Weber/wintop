//! Pixel-resolution Sixel renderer for Windows Terminal (`graph_symbols = "sixel"`).
//!
//! Renders both time-series graphs (`Graph`) and precision bars (`Meter`, `VerticalBar`,
//! `Segmented`) as a synchronized frame overlay on top of `ratatui`:
//! - 48-stop smooth gradients combined with 1D vertical error diffusion (precomputed per pixel row
//!   `y` so every row is constant across `x`, eliminating visible color banding while preserving
//!   full horizontal Sixel RLE compression for tiny payloads and minimal terminal CPU);
//! - Analytic sub-pixel and slope anti-aliasing (3 alpha-blended coverage levels toward the active
//!   background) for smooth, alias-free curves without a harsh bright outline;
//! - Opaque background fill via register `#0` (`active_bg_rgb()`), replacing previous Sixel pixels
//!   atomically in place with zero flash-to-black space erasing;
//! - Per-item diffing so unchanged widgets emit zero bytes on steady-state refreshes, and changed
//!   ones only the text rows or columns that can differ from what is on screen;
//! - `under` series (CPU kernel time, real FPS under frame generation) colored as a darker shade
//!   of the exact graph color at that height/column;
//! - Band height floored to `floor(rect.height * cell.height / 6)` so pixels never spill onto
//!   adjacent text rows;
//! - Emits only palette registers actually used in each widget, inside `BeginSynchronizedUpdate` /
//!   `EndSynchronizedUpdate`.
//!
//! Zero external crates, 100% safe Rust, zero allocations on non-Sixel paths.

use std::cell::RefCell;

use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::terminal::caps::CellPx;
use crate::ui::theme;
use crate::ui::widgets::{Graph, GraphColor, darker, gradient};

/// Hard caps on pixel dimensions for a single Sixel widget.
const MAX_W_PX: usize = 4096;
const MAX_H_PX: usize = 2048;

/// Number of smooth gradient stops for `Height`/`Value` graphs and gradient bars.
/// Combined with 1D vertical error diffusion this eliminates visible banding at Sixel's 0..=100
/// RGB resolution while staying within the classic 256-register limit (`NUM_REGS = 242`) and
/// keeping 100% horizontal RLE compression intact.
const GRAD_STOPS: usize = 48;

/// Register banks for gradient mode (`Height` / `Value`):
/// - `0`: active theme background (explicit opaque fill so redraws never flash black);
/// - `1..=48`: full gradient fill (100% coverage);
/// - `49..=96`: matching `darker(...)` gradient for `under` (CPU kernel time / real FPS);
/// - `97..=144`: 25% coverage anti-aliasing blended toward active background;
/// - `145..=192`: 50% coverage anti-aliasing blended toward active background;
/// - `193..=240`: 75% coverage anti-aliasing blended toward active background;
/// - `241`: 1px baseline / empty track.
const FILL_BASE: usize = 1;
const DARK_BASE: usize = FILL_BASE + GRAD_STOPS; // 49
const AA25_BASE: usize = DARK_BASE + GRAD_STOPS; // 97
const AA50_BASE: usize = AA25_BASE + GRAD_STOPS; // 145
const AA75_BASE: usize = AA50_BASE + GRAD_STOPS; // 193
const EXTRA_REG: usize = AA75_BASE + GRAD_STOPS; // 241
const NUM_REGS: usize = EXTRA_REG + 1; // 242 (indices 0..=241)

/// Captured descriptor of one `Graph` widget.
#[derive(Clone, Debug, PartialEq)]
pub struct SixelPlot {
    pub rect: Rect,
    pub samples: Vec<f64>,
    pub under: Option<Vec<f64>>,
    pub color: GraphColor,
    pub invert: bool,
    pub baseline: Option<Color>,
}

/// Any widget recorded into the current frame's Sixel overlay queue.
#[derive(Clone, Debug, PartialEq)]
pub enum SixelItem {
    Graph(SixelPlot),
    /// Horizontal gradient meter (`Meter`), 1 row tall.
    Meter {
        rect: Rect,
        value: f64,
    },
    /// Vertical gradient thermometer (`VerticalBar`, CPU/GPU temperature).
    VerticalBar {
        rect: Rect,
        value: f64,
    },
    /// Multi-segment horizontal bar (`Segmented`, RAM/VRAM/Commit/Pagefile).
    Segmented {
        rect: Rect,
        parts: Vec<(u64, Color)>,
        total: u64,
    },
}

impl SixelItem {
    pub fn rect(&self) -> Rect {
        match self {
            Self::Graph(p) => p.rect,
            Self::Meter { rect, .. }
            | Self::VerticalBar { rect, .. }
            | Self::Segmented { rect, .. } => *rect,
        }
    }
}

#[derive(Default)]
struct FrameQueue {
    recording: bool,
    /// The images on screen stay as they are (`begin_frame_keep_existing`): widgets only blank
    /// their cells and note their rect in `rects`.
    keep: bool,
    items: Vec<SixelItem>,
    /// Rects recorded in keep mode (capacity reused across frames).
    rects: Vec<Rect>,
}

thread_local! {
    static QUEUE: RefCell<FrameQueue> = RefCell::new(FrameQueue::default());
}

/// Starts a new UI frame. Pass `true` only when Sixel is enabled, supported by the terminal,
/// `cell_px` is known, and no modal is open.
pub fn begin_frame(active: bool) {
    QUEUE.with(|q| {
        let mut q = q.borrow_mut();
        q.recording = active;
        q.keep = false;
        q.items.clear();
    });
}

/// Starts a Sixel frame whose graphs did not change (a text-only redraw, such as the 250 ms FPS
/// number or the clock): widgets still blank their cells, so `ratatui` emits nothing over the
/// images, but no item is built. `kept_layout_matches` then confirms the images are still where
/// the widgets are.
pub fn begin_frame_keep_existing() {
    QUEUE.with(|q| {
        let mut q = q.borrow_mut();
        q.recording = true;
        q.keep = true;
        q.items.clear();
        q.rects.clear();
    });
}

/// Ends a keep-existing frame: `true` when the widgets drew exactly the rects of `shown` (the
/// items on screen), in order. `false` means the layout moved and the frame needs a full redraw.
pub fn kept_layout_matches(shown: &[SixelItem]) -> bool {
    QUEUE.with(|q| {
        let mut q = q.borrow_mut();
        q.recording = false;
        q.keep = false;
        q.rects.len() == shown.len() && q.rects.iter().zip(shown).all(|(r, s)| *r == s.rect())
    })
}

/// Returns `true` when widgets should record into the Sixel overlay queue instead of drawing
/// Braille/block glyphs.
pub fn is_recording() -> bool {
    QUEUE.with(|q| q.borrow().recording)
}

/// In keep-existing mode, notes `area` and returns `true` (the caller builds no item).
fn kept(area: Rect) -> bool {
    QUEUE.with(|q| {
        let mut q = q.borrow_mut();
        if q.keep {
            q.rects.push(area);
        }
        q.keep
    })
}

/// Records the visible right-aligned tail of `graph` into the current frame's Sixel queue.
pub fn record_graph(graph: &Graph<'_>, area: Rect) {
    let slots = usize::from(area.width) * 2;
    if slots == 0 || kept(area) {
        return;
    }
    let scale = if graph.scale.is_finite() && graph.scale > 0.0 {
        graph.scale
    } else {
        1.0
    };
    let scaled = |s: crate::ui::widgets::Samples<'_>| -> Vec<f64> {
        s.tail(slots)
            .iter()
            .map(|v| {
                let scaled = f64::from(v) / scale;
                if scaled.is_finite() {
                    scaled.max(0.0)
                } else {
                    0.0
                }
            })
            .collect()
    };
    let samples = scaled(graph.samples);
    let under = graph.under.map(scaled);
    QUEUE.with(|q| {
        q.borrow_mut().items.push(SixelItem::Graph(SixelPlot {
            rect: area,
            samples,
            under,
            color: graph.color,
            invert: graph.invert,
            baseline: graph.baseline,
        }));
    });
}

/// Records a horizontal gradient `Meter`.
pub fn record_meter(value: f64, area: Rect) {
    if kept(area) {
        return;
    }
    let v = if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    };
    QUEUE.with(|q| {
        q.borrow_mut().items.push(SixelItem::Meter {
            rect: area,
            value: v,
        });
    });
}

/// Records a vertical gradient thermometer (`VerticalBar`).
pub fn record_vertical_bar(value: f64, area: Rect) {
    if kept(area) {
        return;
    }
    let v = if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    };
    QUEUE.with(|q| {
        q.borrow_mut().items.push(SixelItem::VerticalBar {
            rect: area,
            value: v,
        });
    });
}

/// Records a multi-segment horizontal bar (`Segmented`: RAM, VRAM, Commit, Pagefile).
pub fn record_segmented(parts: &[(u64, Color)], total: u64, area: Rect) {
    if total == 0 || kept(area) {
        return;
    }
    QUEUE.with(|q| {
        q.borrow_mut().items.push(SixelItem::Segmented {
            rect: area,
            parts: parts.to_vec(),
            total,
        });
    });
}

/// Takes all recorded Sixel items for the frame just drawn and turns recording off.
pub fn take_items() -> Vec<SixelItem> {
    QUEUE.with(|q| {
        let mut q = q.borrow_mut();
        q.recording = false;
        q.keep = false;
        std::mem::take(&mut q.items)
    })
}

fn rgb_u8(c: Color) -> (u8, u8, u8) {
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (128, 128, 128),
    }
}

/// Linearly blends foreground `fg` with active theme background `bg` (`fg_pct` in 0..=100) for
/// smooth sub-pixel and slope anti-aliasing on both dark and light themes.
fn blend_bg(fg: (u8, u8, u8), bg: (u8, u8, u8), fg_pct: u16) -> (u8, u8, u8) {
    let bg_pct = 100 - fg_pct;
    let mix = |a: u8, b: u8| ((u16::from(a) * fg_pct + u16::from(b) * bg_pct + 50) / 100) as u8;
    (mix(fg.0, bg.0), mix(fg.1, bg.1), mix(fg.2, bg.2))
}

fn active_bg_rgb() -> (u8, u8, u8) {
    theme::th().bg.map_or((0x0c, 0x0c, 0x0c), rgb_u8)
}

/// Fingerprint of the active theme colors used by Sixel rendering, so switching themes always
/// invalidates the per-item Sixel diff cache.
pub fn palette_signature() -> [(u8, u8, u8); 5] {
    let th = theme::th();
    [
        active_bg_rgb(),
        rgb_u8(th.low),
        rgb_u8(th.mid),
        rgb_u8(th.high),
        rgb_u8(th.dim),
    ]
}

/// Fill width in pixels of a `Meter` (what `encode_meter_into` paints).
fn meter_fill_px(rect: Rect, value: f64, cell: CellPx) -> usize {
    let w_px = (usize::from(rect.width) * usize::from(cell.width)).clamp(1, MAX_W_PX);
    if value <= 0.0 {
        0
    } else {
        ((value * w_px as f64).round() as usize).clamp(1, w_px)
    }
}

/// Fill height in pixels of a `VerticalBar` (what `encode_vertical_bar_into` paints).
fn vertical_bar_fill_px(rect: Rect, value: f64, cell: CellPx) -> usize {
    let raw_h_px = (usize::from(rect.height) * usize::from(cell.height)).min(MAX_H_PX);
    let h_px = raw_h_px / 6 * 6;
    if value <= 0.0 || h_px == 0 {
        0
    } else {
        ((value * h_px as f64).round() as usize).clamp(1, h_px)
    }
}

/// Most parts a `Segmented` bar draws (one register each, plus the dim empty track).
const MAX_PARTS: usize = 16;

/// Pixel spans of a `Segmented` bar as `(end_x, part index)`, in order (1px minimum for non-zero
/// parts so small categories stay visible); returns how many were written to `spans`.
fn segment_spans(
    parts: &[(u64, Color)],
    total: u64,
    w_px: usize,
    spans: &mut [(usize, usize); MAX_PARTS],
) -> usize {
    let mut n = 0;
    let mut acc_bytes = 0u64;
    let mut cursor_x = 0usize;
    for (idx, &(bytes, _)) in parts.iter().take(MAX_PARTS).enumerate() {
        if bytes == 0 || cursor_x >= w_px {
            continue;
        }
        acc_bytes = acc_bytes.saturating_add(bytes);
        let target_x = ((acc_bytes as f64 / total as f64) * w_px as f64)
            .round()
            .clamp(0.0, w_px as f64) as usize;
        let end_x = target_x.max(cursor_x + 1).min(w_px);
        spans[n] = (end_x, idx);
        n += 1;
        cursor_x = end_x;
    }
    n
}

/// `true` when `a` and `b` draw the same pixels at `cell` size: bars compare their quantized fill
/// (a sub-pixel change in a value is not resent to the terminal); graphs compare exactly.
pub fn visually_equal(a: &SixelItem, b: &SixelItem, cell: CellPx) -> bool {
    match (a, b) {
        (
            SixelItem::Meter {
                rect: ra,
                value: va,
            },
            SixelItem::Meter {
                rect: rb,
                value: vb,
            },
        ) => ra == rb && meter_fill_px(*ra, *va, cell) == meter_fill_px(*rb, *vb, cell),
        (
            SixelItem::VerticalBar {
                rect: ra,
                value: va,
            },
            SixelItem::VerticalBar {
                rect: rb,
                value: vb,
            },
        ) => {
            ra == rb && vertical_bar_fill_px(*ra, *va, cell) == vertical_bar_fill_px(*rb, *vb, cell)
        }
        (
            SixelItem::Segmented {
                rect: ra,
                parts: pa,
                total: ta,
            },
            SixelItem::Segmented {
                rect: rb,
                parts: pb,
                total: tb,
            },
        ) => {
            if ra != rb || (*ta > 0) != (*tb > 0) {
                return false;
            }
            if *ta == 0 {
                return true;
            }
            let w_px = (usize::from(ra.width) * usize::from(cell.width)).clamp(1, MAX_W_PX);
            let (mut sa, mut sb) = ([(0, 0); MAX_PARTS], [(0, 0); MAX_PARTS]);
            let na = segment_spans(pa, *ta, w_px, &mut sa);
            let nb = segment_spans(pb, *tb, w_px, &mut sb);
            na == nb
                && sa[..na]
                    .iter()
                    .zip(&sb[..nb])
                    .all(|(&(ea, ia), &(eb, ib))| ea == eb && pa[ia].1 == pb[ib].1)
        }
        _ => a == b,
    }
}

/// Makes `cur` (visually equal to `shown`, the item on screen) carry `shown`'s values, so later
/// sub-pixel changes are measured against what was drawn and cannot creep past a pixel unseen.
pub fn keep_shown(cur: &mut SixelItem, shown: &SixelItem) {
    match (cur, shown) {
        (SixelItem::Meter { value, .. }, SixelItem::Meter { value: v, .. })
        | (SixelItem::VerticalBar { value, .. }, SixelItem::VerticalBar { value: v, .. }) => {
            *value = *v;
        }
        (
            SixelItem::Segmented { parts, total, .. },
            SixelItem::Segmented {
                parts: p, total: t, ..
            },
        ) => {
            parts.clone_from(p);
            *total = *t;
        }
        _ => {}
    }
}

/// 64-bit hash of the encoded bytes, eight at a time.
fn hash_bytes(bytes: &[u8]) -> u64 {
    let (chunks, rest) = bytes.as_chunks::<8>();
    let mut tail = [0u8; 8];
    tail[..rest.len()].copy_from_slice(rest);
    chunks
        .iter()
        .chain([&tail, &(bytes.len() as u64).to_le_bytes()])
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, c| {
            let h = (h ^ u64::from_le_bytes(*c)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            h ^ (h >> 32)
        })
}

/// End column (exclusive, in pixels) and color of a run in a `Segmented` bar.
type ColorRun = (u16, (u8, u8, u8));

/// What an item left on screen, in pixels of its own rect: enough to know which part of the image
/// differs when the item changes, so only that part is sent again.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Drawn {
    /// Rows `[top, bottom)` that may hold anything but background (`top == bottom`: none).
    Graph { top: usize, bottom: usize },
    /// First filled row.
    VerticalBar { fill_top: usize },
    /// Filled columns.
    Meter { fill: usize },
    /// Color runs from the left edge as `(end column, color)`; the first `n` entries are valid.
    Segmented {
        runs: [ColorRun; MAX_PARTS + 1],
        n: usize,
    },
}

/// An item on screen: where, the hash of the bytes last sent for it, and what they left there.
#[derive(Clone, Copy)]
struct Shown {
    rect: Rect,
    hash: u64,
    drawn: Drawn,
}

/// Smallest run of whole text rows that repaints the pixel rows `[top, bottom)`: the first text
/// row and the number of 6-pixel bands from its top edge. Starts higher when the last band would
/// otherwise spill into the text row below the rect (`raw_h_px` tall).
fn row_window(top: usize, bottom: usize, cell_h: usize, raw_h_px: usize) -> (usize, usize) {
    let mut row = top / cell_h;
    loop {
        let bands = (bottom - row * cell_h).div_ceil(6);
        if row == 0 || row * cell_h + bands * 6 <= raw_h_px {
            return (row, bands);
        }
        row -= 1;
    }
}

/// Smallest run of whole text columns (as a pixel range) that repaints the pixel columns
/// `[left, right)`.
fn col_window(left: usize, right: usize, cell_w: usize, w_px: usize) -> (usize, usize) {
    (
        left / cell_w * cell_w,
        (right.div_ceil(cell_w) * cell_w).min(w_px),
    )
}

/// Pixel columns `[left, right)` where two runs of colors over the same width differ.
fn runs_diff(a: &[ColorRun], b: &[ColorRun]) -> Option<(usize, usize)> {
    let (mut i, mut j, mut x) = (0, 0, 0);
    let mut diff: Option<(u16, u16)> = None;
    while let (Some(&(end_a, color_a)), Some(&(end_b, color_b))) = (a.get(i), b.get(j)) {
        let end = end_a.min(end_b);
        if color_a != color_b && end > x {
            diff = Some((diff.map_or(x, |d| d.0), end));
        }
        x = x.max(end);
        i += usize::from(end_a == end);
        j += usize::from(end_b == end);
    }
    diff.map(|(l, r)| (usize::from(l), usize::from(r)))
}

/// Bits of the band at `y0` that belong to the image (rows below `h_px` stay untouched).
fn band_rows(y0: usize, h_px: usize) -> u8 {
    match h_px.saturating_sub(y0) {
        n @ 0..6 => (1 << n) - 1,
        _ => 0x3f,
    }
}

/// No pool row assigned to a register in the current band.
const NO_SLOT: u8 = u8::MAX;

/// Reusable encoder scratch buffers to keep steady-state Sixel rendering allocation-free.
pub struct Encoder {
    out: Vec<u8>,
    band_buf: Vec<u8>,
    y_a: Vec<f64>,
    y_b: Vec<f64>,
    y_under: Vec<i32>,
    col_val: Vec<f64>,
    col_active: Vec<bool>,
    col_zero: Vec<bool>,
    painted: Vec<u8>,
    row_stop: Vec<usize>,
    /// Registers used in the current band, in order of first use.
    used_band_regs: Vec<usize>,
    /// Band-local mask rows: a register gets one (zeroed) on its first pixel in a band.
    pool: Vec<Vec<u8>>,
    /// Pool row of each register in the current band (`NO_SLOT` = unused).
    reg_slot: [u8; NUM_REGS],
    /// Width in pixels of the mask rows of the item being encoded.
    mask_w: usize,
    /// Emit the cursor move of each image (off for `encode_single`).
    place: bool,
    /// Register of each pixel column of a `Segmented` bar.
    col_reg: Vec<u8>,
    /// Theme colors the cached palettes below were built for.
    palette_key: Option<[(u8, u8, u8); 5]>,
    /// `Height`/`Value` graph palette (background, fill, darker and anti-aliasing banks).
    grad_palette: [(u8, u8, u8); NUM_REGS],
    /// Gradient bar palette (background, the gradient stops, dim empty track).
    bar_palette: [(u8, u8, u8); GRAD_STOPS + 2],
    /// The items on screen (frame path only).
    emitted: Vec<Shown>,
    next_emitted: Vec<Shown>,
}

impl Default for Encoder {
    fn default() -> Self {
        Self {
            out: Vec::new(),
            band_buf: Vec::new(),
            y_a: Vec::new(),
            y_b: Vec::new(),
            y_under: Vec::new(),
            col_val: Vec::new(),
            col_active: Vec::new(),
            col_zero: Vec::new(),
            painted: Vec::new(),
            row_stop: Vec::new(),
            used_band_regs: Vec::with_capacity(16),
            pool: Vec::new(),
            reg_slot: [NO_SLOT; NUM_REGS],
            mask_w: 0,
            place: false,
            col_reg: Vec::new(),
            palette_key: None,
            grad_palette: [(0, 0, 0); NUM_REGS],
            bar_palette: [(0, 0, 0); GRAD_STOPS + 2],
            emitted: Vec::new(),
            next_emitted: Vec::new(),
        }
    }
}

/// Appends a cursor move to the 0-based cell `(x, y)` (`CSI y+1;x+1 H`).
fn push_cup(out: &mut Vec<u8>, x: u16, y: u16) {
    out.extend_from_slice(b"\x1b[");
    push_num(out, usize::from(y) + 1);
    out.push(b';');
    push_num(out, usize::from(x) + 1);
    out.push(b'H');
}

impl Encoder {
    /// Appends Sixel graphics for changed `items` to `out` (the frame buffer the caller writes to
    /// the terminal once).
    ///
    /// Every widget paints its own opaque `#0` theme background pixel-for-pixel so updating an
    /// existing graph never flashes black. Unchanged items (`changed[i] == false`) emit zero
    /// bytes, and so does an item whose encoded bytes equal the ones last emitted at its rect.
    /// A changed item only sends the text rows (graphs, vertical bars) or columns (horizontal
    /// bars) whose pixels can differ from what it left on screen: the terminal repaints a whole
    /// screen row, text included, for every row an image touches.
    /// Only vacated blank cells (`erase_runs`: `(x, y, width)`) are space-erased.
    pub fn encode_frame_into(
        &mut self,
        out: &mut Vec<u8>,
        items: &[SixelItem],
        changed: &[bool],
        erase_runs: &[(u16, u16, u16)],
        cell: CellPx,
        term_height: u16,
    ) {
        std::mem::swap(&mut self.out, out);
        if !erase_runs.is_empty() {
            self.out.extend_from_slice(b"\x1b[0m");
            for &(x, y, w) in erase_runs {
                if y < term_height && w > 0 {
                    push_cup(&mut self.out, x, y);
                    self.out.resize(self.out.len() + usize::from(w), b' ');
                }
            }
        }

        self.next_emitted.clear();
        for (idx, item) in items.iter().enumerate() {
            let rect = item.rect();
            let last = self.emitted.iter().find(|s| s.rect == rect).copied();
            if changed.get(idx).copied() == Some(false) {
                // Still on screen as last drawn.
                self.next_emitted.extend(last);
                continue;
            }
            // Never paint on the terminal's bottommost row (footer bar) to avoid Sixel scrolling.
            if rect.bottom() >= term_height || rect.width == 0 || rect.height == 0 {
                continue;
            }
            let start = self.out.len();
            let Some(drawn) = self.encode_item(item, cell, last.map(|s| s.drawn), true) else {
                continue;
            };
            let hash = match last {
                Some(s) if start == self.out.len() => s.hash,
                _ => hash_bytes(&self.out[start..]),
            };
            if last.is_some_and(|s| s.hash == hash) {
                // The same image is already there.
                self.out.truncate(start);
            }
            self.next_emitted.push(Shown { rect, hash, drawn });
        }
        // Rects not drawn this frame are forgotten: whatever covers them now is unknown.
        std::mem::swap(&mut self.emitted, &mut self.next_emitted);
        std::mem::swap(&mut self.out, out);
    }

    /// Forgets what is on screen (after a clear, a palette change or a resize), so the next frame
    /// emits every item.
    pub fn reset_cache(&mut self) {
        self.emitted.clear();
    }

    /// Encodes a single `SixelItem` as a standalone Sixel byte sequence (used by tests & fuzzing).
    #[cfg(test)]
    pub fn encode_single(&mut self, item: &SixelItem, cell: CellPx) -> &[u8] {
        self.out.clear();
        self.encode_item(item, cell, None, false);
        &self.out
    }

    /// Appends the part of `item` that differs from `shown` (all of it when `None`), preceded by
    /// the cursor move when `place`. Returns what is on screen afterwards (`None`: too small to
    /// draw, nothing appended).
    fn encode_item(
        &mut self,
        item: &SixelItem,
        cell: CellPx,
        shown: Option<Drawn>,
        place: bool,
    ) -> Option<Drawn> {
        self.place = place;
        match item {
            SixelItem::Graph(plot) => self.encode_graph_into(plot, cell, shown),
            SixelItem::Meter { rect, value } => self.encode_meter_into(*rect, *value, cell, shown),
            SixelItem::VerticalBar { rect, value } => {
                self.encode_vertical_bar_into(*rect, *value, cell, shown)
            }
            SixelItem::Segmented { rect, parts, total } => {
                self.encode_segmented_into(*rect, parts, *total, cell, shown)
            }
        }
    }

    fn prepare_masks(&mut self, w_px: usize) {
        self.mask_w = w_px;
        self.painted.clear();
        self.painted.resize(w_px, 0);
    }

    /// Mask row of `reg` in the current band: on the register's first use in the band it takes a
    /// zeroed pool row and joins `used_band_regs`.
    fn mask(&mut self, reg: usize) -> &mut [u8] {
        let mut slot = self.reg_slot[reg];
        if slot == NO_SLOT {
            let n = self.used_band_regs.len();
            if n == self.pool.len() {
                self.pool.push(Vec::new());
            }
            let row = &mut self.pool[n];
            row.clear();
            row.resize(self.mask_w, 0);
            slot = n as u8;
            self.reg_slot[reg] = slot;
            self.used_band_regs.push(reg);
        }
        &mut self.pool[usize::from(slot)]
    }

    /// Emits the band's registers in ascending order and releases their pool rows.
    fn emit_band(&mut self, used_global: &mut [bool]) {
        self.used_band_regs.sort_unstable();
        for (idx, &reg) in self.used_band_regs.iter().enumerate() {
            used_global[reg] = true;
            if idx > 0 {
                self.band_buf.push(b'$');
            }
            push_select(&mut self.band_buf, reg);
            let slot = std::mem::replace(&mut self.reg_slot[reg], NO_SLOT);
            emit_rle_row(&mut self.band_buf, &self.pool[usize::from(slot)]);
        }
        self.used_band_regs.clear();
    }

    /// Rebuilds the cached gradient palettes when the theme colors changed.
    fn refresh_palettes(&mut self) {
        let key = palette_signature();
        if self.palette_key == Some(key) {
            return;
        }
        self.palette_key = Some(key);
        let bg = key[0];
        self.grad_palette = [(0, 0, 0); NUM_REGS];
        self.grad_palette[0] = bg;
        self.bar_palette[0] = bg;
        for k in 0..GRAD_STOPS {
            let t = k as f64 / (GRAD_STOPS - 1) as f64;
            let c = gradient(t);
            let rgb = rgb_u8(c);
            self.grad_palette[FILL_BASE + k] = rgb;
            self.grad_palette[DARK_BASE + k] = rgb_u8(darker(c));
            self.grad_palette[AA25_BASE + k] = blend_bg(rgb, bg, 25);
            self.grad_palette[AA50_BASE + k] = blend_bg(rgb, bg, 50);
            self.grad_palette[AA75_BASE + k] = blend_bg(rgb, bg, 75);
            self.bar_palette[1 + k] = rgb;
        }
        self.bar_palette[GRAD_STOPS + 1] = key[4];
    }

    /// Appends the image in `band_buf`, whose top left cell is `origin`.
    fn finish_sixel(
        &mut self,
        origin: (u16, u16),
        w_px: usize,
        h_px: usize,
        palette: &[(u8, u8, u8)],
        used_global: &[bool],
    ) {
        if self.place {
            push_cup(&mut self.out, origin.0, origin.1);
        }
        self.out.extend_from_slice(b"\x1bP0;1;0q\"1;1;");
        push_num(&mut self.out, w_px);
        self.out.push(b';');
        push_num(&mut self.out, h_px);
        for (reg, (&used, &rgb)) in used_global.iter().zip(palette.iter()).enumerate() {
            if used {
                emit_palette_reg(&mut self.out, reg, rgb);
            }
        }
        self.out.extend_from_slice(&self.band_buf);
        self.out.extend_from_slice(b"\x1b\\");
    }

    fn encode_graph_into(
        &mut self,
        plot: &SixelPlot,
        cell: CellPx,
        shown: Option<Drawn>,
    ) -> Option<Drawn> {
        let w_px = (usize::from(plot.rect.width) * usize::from(cell.width)).clamp(1, MAX_W_PX);
        let raw_h_px = (usize::from(plot.rect.height) * usize::from(cell.height)).min(MAX_H_PX);
        // Floor to whole 6-pixel Sixel bands so the image NEVER spills into the text row below.
        let h_px = raw_h_px / 6 * 6;
        if h_px == 0 {
            return None;
        }

        let slots = usize::from(plot.rect.width) * 2;
        let n = plot.samples.len().min(slots);

        self.y_a.clear();
        self.y_a.resize(w_px, 0.0);
        self.y_b.clear();
        self.y_b.resize(w_px, 0.0);
        self.y_under.clear();
        self.y_under.resize(w_px, -1);
        self.col_val.clear();
        self.col_val.resize(w_px, 0.0);
        self.col_active.clear();
        self.col_active.resize(w_px, false);
        self.col_zero.clear();
        self.col_zero.resize(w_px, true);

        if n > 0 && slots > 0 {
            let start_slot = slots - n;
            let x_start = (start_slot * w_px) / slots;
            let active_w = w_px.saturating_sub(x_start);
            let h_f = h_px as f64;
            let h_max = (h_px.saturating_sub(1)) as f64;
            let tail = &plot.samples[plot.samples.len() - n..];
            let under_slice = plot.under.as_deref();

            // The right edge of a column is the left edge of the next one.
            let mut edge = None;
            for dx in 0..active_w {
                let x = x_start + dx;
                let (v_l, v_r) = sample_col_edges(tail, dx, active_w, edge);
                edge = Some(v_r);
                let v = 0.5 * (v_l + v_r);
                self.col_active[x] = true;
                self.col_val[x] = v;
                let cl_l = v_l.clamp(0.0, 1.0);
                let cl_r = v_r.clamp(0.0, 1.0);
                if cl_l > 0.0 || cl_r > 0.0 {
                    self.col_zero[x] = false;
                    let (y_l, y_r) = if plot.invert {
                        (cl_l * h_f, cl_r * h_f)
                    } else {
                        ((1.0 - cl_l) * h_f, (1.0 - cl_r) * h_f)
                    };
                    self.y_a[x] = y_l.min(y_r);
                    self.y_b[x] = y_l.max(y_r);
                }
                if let Some(u_all) = under_slice {
                    let u_n = u_all.len().min(n);
                    if u_n > 0 {
                        let u_tail = &u_all[u_all.len() - u_n..];
                        let u_start_dx = ((n - u_n) * active_w) / n;
                        if dx >= u_start_dx {
                            let u = sample_at(u_tail, dx - u_start_dx, active_w - u_start_dx)
                                .clamp(0.0, v.clamp(0.0, 1.0));
                            if u > 0.0 {
                                let uh = (u * h_max).round() as i32;
                                let uh = uh.clamp(1, h_px as i32 - 1);
                                self.y_under[x] = if plot.invert {
                                    uh
                                } else {
                                    (h_px as i32 - 1) - uh
                                };
                            }
                        }
                    }
                }
            }
        }

        let base_y = if plot.invert { 0 } else { h_px - 1 };
        let has_baseline = plot.baseline.is_some();
        let (top, bottom) =
            self.graph_ink(h_px, plot.invert, (has_baseline && n > 0).then_some(base_y));
        let drawn = Drawn::Graph { top, bottom };
        // Outside the rows either image painted there is only background, before and after.
        let (row, bands) = match shown {
            Some(Drawn::Graph { top: t, bottom: b }) => {
                let (top, bottom) = match (top < bottom, t < b) {
                    (true, true) => (top.min(t), bottom.max(b)),
                    (true, false) => (top, bottom),
                    (false, true) => (t, b),
                    (false, false) => return Some(drawn),
                };
                row_window(top, bottom, usize::from(cell.height), raw_h_px)
            }
            _ => (0, h_px / 6),
        };
        let first_y = row * usize::from(cell.height);

        self.refresh_palettes();
        let bg = self.grad_palette[0];
        let mut palette = [(0u8, 0u8, 0u8); NUM_REGS];
        palette[0] = bg;
        let max_reg: usize;
        let baseline_reg: usize;

        match plot.color {
            GraphColor::Height | GraphColor::Value => {
                palette = self.grad_palette;
                baseline_reg = EXTRA_REG;
                max_reg = EXTRA_REG;
            }
            GraphColor::Fixed(c) => {
                let rgb = rgb_u8(c);
                palette[1] = rgb;
                palette[4] = rgb_u8(darker(c));
                palette[7] = blend_bg(rgb, bg, 25);
                palette[10] = blend_bg(rgb, bg, 50);
                palette[13] = blend_bg(rgb, bg, 75);
                baseline_reg = 16;
                max_reg = 16;
            }
            GraphColor::Threshold { base, alert, .. } => {
                for (slot, c) in [(0usize, base), (1, alert)] {
                    let rgb = rgb_u8(c);
                    palette[1 + slot] = rgb;
                    palette[4 + slot] = rgb_u8(darker(c));
                    palette[7 + slot] = blend_bg(rgb, bg, 25);
                    palette[10 + slot] = blend_bg(rgb, bg, 50);
                    palette[13 + slot] = blend_bg(rgb, bg, 75);
                }
                baseline_reg = 16;
                max_reg = 16;
            }
            GraphColor::Bands {
                base, over, low, ..
            } => {
                for (slot, c) in [(0usize, base), (1, over), (2, low)] {
                    let rgb = rgb_u8(c);
                    palette[1 + slot] = rgb;
                    palette[4 + slot] = rgb_u8(darker(c));
                    palette[7 + slot] = blend_bg(rgb, bg, 25);
                    palette[10 + slot] = blend_bg(rgb, bg, 50);
                    palette[13 + slot] = blend_bg(rgb, bg, 75);
                }
                baseline_reg = 16;
                max_reg = 16;
            }
        }
        if let Some(bc) = plot.baseline {
            palette[baseline_reg] = rgb_u8(bc);
        }

        self.prepare_masks(w_px);
        self.band_buf.clear();
        if matches!(plot.color, GraphColor::Height) {
            fill_vertical_stops(&mut self.row_stop, h_px, plot.invert);
        }
        let mut used_global = [false; NUM_REGS];

        for b in 0..bands {
            let y0 = first_y + b * 6;
            self.painted.fill(0);

            let mut next_x = 0;
            while next_x < w_px {
                let x = next_x;
                next_x += 1;
                if !self.col_active[x] {
                    continue;
                }
                let is_zero = self.col_zero[x];
                let ya = self.y_a[x];
                let yb = self.y_b[x];
                let yu = self.y_under[x];
                let val = self.col_val[x];
                // A band wholly on the empty side of the line paints nothing but the baseline
                // (coverage 0 in every row), so skip the per-pixel loop for it.
                let band_end = (y0 + 6).min(h_px);
                let band_empty = is_zero
                    || if plot.invert {
                        y0 as f64 >= yb
                    } else {
                        band_end as f64 <= ya
                    };
                let base_in_band = has_baseline && (y0..band_end).contains(&base_y);
                if band_empty && !base_in_band {
                    continue;
                }

                // Neighbor columns filled over the whole band in the same registers: paint them
                // as one run (only the columns under the line itself need the loop below).
                if let Some(under) = self.solid_band(x, y0, plot.invert) {
                    let key = |col: usize| match plot.color {
                        GraphColor::Height => 0,
                        color if under => under_register(color, self.col_val[col], 0),
                        color => fill_register(color, self.col_val[col], 0),
                    };
                    let flat = key(x);
                    while next_x < w_px
                        && self.col_active[next_x]
                        && self.solid_band(next_x, y0, plot.invert) == Some(under)
                        && key(next_x) == flat
                    {
                        next_x += 1;
                    }
                    for y in y0..band_end {
                        let reg = match plot.color {
                            GraphColor::Height if under => DARK_BASE + self.row_stop[y],
                            GraphColor::Height => FILL_BASE + self.row_stop[y],
                            _ => flat,
                        };
                        let bit = 1u8 << (y - y0);
                        for m in &mut self.mask(reg)[x..next_x] {
                            *m |= bit;
                        }
                    }
                    self.painted[x..next_x].fill(band_rows(y0, h_px));
                    continue;
                }

                for dy in 0..6 {
                    let y = y0 + dy;
                    if y >= h_px {
                        break;
                    }
                    let yi = y as i32;
                    let bit = 1u8 << dy;

                    if is_zero {
                        if has_baseline && y == base_y {
                            self.mask(baseline_reg)[x] |= bit;
                            self.painted[x] |= bit;
                        }
                        continue;
                    }

                    let cov = pixel_coverage(yi, ya, yb, plot.invert);
                    if cov < 0.125 {
                        if has_baseline && y == base_y {
                            self.mask(baseline_reg)[x] |= bit;
                            self.painted[x] |= bit;
                        }
                        continue;
                    }

                    let v_stop = if matches!(plot.color, GraphColor::Height) {
                        self.row_stop[y]
                    } else {
                        0
                    };
                    let reg = if cov >= 0.875 {
                        let is_under = yu >= 0 && if plot.invert { yi <= yu } else { yi >= yu };
                        if is_under {
                            under_register(plot.color, val, v_stop)
                        } else {
                            fill_register(plot.color, val, v_stop)
                        }
                    } else if cov >= 0.625 {
                        aa_register(plot.color, val, v_stop, 2)
                    } else if cov >= 0.375 {
                        aa_register(plot.color, val, v_stop, 1)
                    } else {
                        aa_register(plot.color, val, v_stop, 0)
                    };
                    self.mask(reg)[x] |= bit;
                    self.painted[x] |= bit;
                }
            }

            // Fill every unpainted pixel in the 6px band with opaque background register `#0`
            // so overwriting an existing graph replaces stale pixels without flashing black.
            let rows = band_rows(y0, h_px);
            for x in 0..w_px {
                let bg_bits = rows & !self.painted[x];
                if bg_bits != 0 {
                    self.mask(0)[x] = bg_bits;
                }
            }

            self.emit_band(&mut used_global);
            if b + 1 < bands {
                self.band_buf.push(b'-');
            }
        }

        self.finish_sixel(
            (plot.rect.x, plot.rect.y + row as u16),
            w_px,
            bands * 6,
            &palette[..=max_reg],
            &used_global[..=max_reg],
        );
        Some(drawn)
    }

    /// Column `x` is filled in every row of the band at `y0`: `Some(true)` when all of them are in
    /// the `under` part, `Some(false)` when none is, `None` when the line or the `under` boundary
    /// crosses the band (or the column has no value).
    fn solid_band(&self, x: usize, y0: usize, invert: bool) -> Option<bool> {
        let (first, last) = (y0 as i32, y0 as i32 + 5);
        let solid = !self.col_zero[x]
            && if invert {
                (y0 + 6) as f64 <= self.y_a[x]
            } else {
                y0 as f64 >= self.y_b[x]
            };
        if !solid {
            return None;
        }
        let yu = self.y_under[x];
        let is_under = |y: i32| yu >= 0 && if invert { y <= yu } else { y >= yu };
        (is_under(first) == is_under(last)).then(|| is_under(first))
    }

    /// Pixel rows `[top, bottom)` the graph in the column buffers may paint, `base_y` included
    /// (`top == bottom`: none).
    fn graph_ink(&self, h_px: usize, invert: bool, base_y: Option<usize>) -> (usize, usize) {
        let base = base_y.map_or((h_px, 0), |y| (y, y + 1));
        let lines = || (0..self.col_zero.len()).filter(|&x| !self.col_zero[x]);
        let ink = if lines().next().is_none() {
            (h_px, 0)
        } else if invert {
            let low = lines().fold(0.0, |m: f64, x| m.max(self.y_b[x]));
            (0, (low.ceil() as usize).min(h_px))
        } else {
            let high = lines().fold(h_px as f64, |m, x| m.min(self.y_a[x]));
            (high.floor() as usize, h_px)
        };
        let (top, bottom) = (ink.0.min(base.0), ink.1.max(base.1));
        if top < bottom { (top, bottom) } else { (0, 0) }
    }

    fn encode_meter_into(
        &mut self,
        rect: Rect,
        value: f64,
        cell: CellPx,
        shown: Option<Drawn>,
    ) -> Option<Drawn> {
        let w_px = (usize::from(rect.width) * usize::from(cell.width)).clamp(1, MAX_W_PX);
        let raw_h_px = (usize::from(rect.height) * usize::from(cell.height)).min(MAX_H_PX);
        let bands = raw_h_px / 6;
        if bands == 0 {
            return None;
        }
        let h_px = bands * 6;
        let fill_px = meter_fill_px(rect, value, cell);
        let drawn = Drawn::Meter { fill: fill_px };
        let (x0, x1) = match shown {
            Some(Drawn::Meter { fill }) if fill == fill_px => return Some(drawn),
            Some(Drawn::Meter { fill }) => col_window(
                fill.min(fill_px),
                fill.max(fill_px),
                usize::from(cell.width),
                w_px,
            ),
            _ => (0, w_px),
        };

        let dim_reg = GRAD_STOPS + 1;
        self.refresh_palettes();
        let palette = self.bar_palette;

        let (y_min, y_max) = bar_vertical_span(h_px);
        self.prepare_masks(x1 - x0);
        self.band_buf.clear();
        let mut used_global = [false; GRAD_STOPS + 2];
        let denom = w_px.saturating_sub(1).max(1) as f64;

        for b in 0..bands {
            let y0 = b * 6;
            let row_bits = span_band_mask(y0, h_px, y_min, y_max);
            let bg_bits = 0x3f & !row_bits;
            if bg_bits != 0 {
                self.mask(0).fill(bg_bits);
            }
            if row_bits != 0 {
                for x in x0..fill_px.min(x1) {
                    let reg = 1 + grad_stop_nearest(x as f64 / denom);
                    self.mask(reg)[x - x0] = row_bits;
                }
                if fill_px < x1 {
                    self.mask(dim_reg)[fill_px.max(x0) - x0..].fill(row_bits);
                }
            }
            self.emit_band(&mut used_global);
            if b + 1 < bands {
                self.band_buf.push(b'-');
            }
        }

        let x = rect.x + (x0 / usize::from(cell.width)) as u16;
        self.finish_sixel((x, rect.y), x1 - x0, h_px, &palette, &used_global);
        Some(drawn)
    }

    fn encode_vertical_bar_into(
        &mut self,
        rect: Rect,
        value: f64,
        cell: CellPx,
        shown: Option<Drawn>,
    ) -> Option<Drawn> {
        let w_px = (usize::from(rect.width) * usize::from(cell.width)).clamp(1, MAX_W_PX);
        let raw_h_px = (usize::from(rect.height) * usize::from(cell.height)).min(MAX_H_PX);
        let h_px = raw_h_px / 6 * 6;
        if h_px == 0 {
            return None;
        }
        let fill_px = vertical_bar_fill_px(rect, value, cell);
        let fill_top_y = h_px.saturating_sub(fill_px);
        let drawn = Drawn::VerticalBar {
            fill_top: fill_top_y,
        };
        let (row, bands) = match shown {
            Some(Drawn::VerticalBar { fill_top }) if fill_top == fill_top_y => return Some(drawn),
            Some(Drawn::VerticalBar { fill_top }) => row_window(
                fill_top.min(fill_top_y),
                fill_top.max(fill_top_y),
                usize::from(cell.height),
                raw_h_px,
            ),
            _ => (0, h_px / 6),
        };
        let first_y = row * usize::from(cell.height);

        // Leave clean 2px horizontal side margins inside narrow 1-column thermometer bars.
        let pad_x = if w_px >= 6 { 2 } else { 0 };
        let x0 = pad_x;
        let x1 = w_px.saturating_sub(pad_x).max(x0 + 1);

        let dim_reg = GRAD_STOPS + 1;
        self.refresh_palettes();
        let palette = self.bar_palette;

        self.prepare_masks(w_px);
        self.band_buf.clear();
        fill_vertical_stops(&mut self.row_stop, h_px, false);
        let mut used_global = [false; GRAD_STOPS + 2];

        for b in 0..bands {
            let y0 = first_y + b * 6;
            let rows = band_rows(y0, h_px);
            if x0 > 0 {
                self.mask(0)[..x0].fill(rows);
            }
            if x1 < w_px {
                self.mask(0)[x1..w_px].fill(rows);
            }
            for dy in 0..6 {
                let y = y0 + dy;
                if y >= h_px {
                    break;
                }
                let bit = 1u8 << dy;
                let reg = if y >= fill_top_y {
                    1 + self.row_stop[y]
                } else {
                    dim_reg
                };
                for slot in &mut self.mask(reg)[x0..x1] {
                    *slot |= bit;
                }
            }
            self.emit_band(&mut used_global);
            if b + 1 < bands {
                self.band_buf.push(b'-');
            }
        }

        let origin = (rect.x, rect.y + row as u16);
        self.finish_sixel(origin, w_px, bands * 6, &palette, &used_global);
        Some(drawn)
    }

    fn encode_segmented_into(
        &mut self,
        rect: Rect,
        parts: &[(u64, Color)],
        total: u64,
        cell: CellPx,
        shown: Option<Drawn>,
    ) -> Option<Drawn> {
        if total == 0 {
            return None;
        }
        let w_px = (usize::from(rect.width) * usize::from(cell.width)).clamp(1, MAX_W_PX);
        let raw_h_px = (usize::from(rect.height) * usize::from(cell.height)).min(MAX_H_PX);
        let bands = raw_h_px / 6;
        if bands == 0 {
            return None;
        }
        let h_px = bands * 6;

        // Up to 16 distinct parts + 1 dim empty-track register.
        let n_parts = parts.len().min(MAX_PARTS);
        let dim_reg = n_parts + 1;
        let mut palette = [(0u8, 0u8, 0u8); MAX_PARTS + 2];
        palette[0] = active_bg_rgb();
        for (idx, &(_, color)) in parts.iter().take(n_parts).enumerate() {
            palette[1 + idx] = rgb_u8(color);
        }
        palette[dim_reg] = rgb_u8(theme::th().dim);

        let mut spans = [(0, 0); MAX_PARTS];
        let n_spans = segment_spans(parts, total, w_px, &mut spans);
        self.col_reg.clear();
        self.col_reg.resize(w_px, dim_reg as u8);
        let mut cursor_x = 0usize;
        for &(end_x, idx) in &spans[..n_spans] {
            self.col_reg[cursor_x..end_x].fill(1 + idx as u8);
            cursor_x = end_x;
        }
        let mut runs = [(0, (0, 0, 0)); MAX_PARTS + 1];
        for (run, &(end_x, idx)) in runs.iter_mut().zip(&spans[..n_spans]) {
            *run = (end_x as u16, palette[1 + idx]);
        }
        runs[n_spans] = (w_px as u16, palette[dim_reg]);
        let n = n_spans + 1;
        let drawn = Drawn::Segmented { runs, n };
        let (x0, x1) = match &shown {
            Some(Drawn::Segmented { runs: r, n: m }) => {
                let Some((left, right)) = runs_diff(&r[..*m], &runs[..n]) else {
                    return Some(drawn);
                };
                col_window(left, right, usize::from(cell.width), w_px)
            }
            _ => (0, w_px),
        };

        let (y_min, y_max) = bar_vertical_span(h_px);
        self.prepare_masks(x1 - x0);
        self.band_buf.clear();
        let mut used_global = [false; MAX_PARTS + 2];

        for b in 0..bands {
            let y0 = b * 6;
            let row_bits = span_band_mask(y0, h_px, y_min, y_max);
            let bg_bits = 0x3f & !row_bits;
            if bg_bits != 0 {
                self.mask(0).fill(bg_bits);
            }
            if row_bits != 0 {
                for x in x0..x1 {
                    let reg = usize::from(self.col_reg[x]);
                    self.mask(reg)[x - x0] = row_bits;
                }
            }
            self.emit_band(&mut used_global);
            if b + 1 < bands {
                self.band_buf.push(b'-');
            }
        }

        let x = rect.x + (x0 / usize::from(cell.width)) as u16;
        self.finish_sixel(
            (x, rect.y),
            x1 - x0,
            h_px,
            &palette[..=dim_reg],
            &used_global[..=dim_reg],
        );
        Some(drawn)
    }
}

/// Vertical pixel span `[y_min, y_max)` for sleek 1-row horizontal bars (centered with subtle
/// top/bottom padding so adjacent RAM/VRAM rows stay visually separated).
fn bar_vertical_span(h_px: usize) -> (usize, usize) {
    if h_px >= 14 {
        let pad = h_px / 6;
        (pad, h_px - pad)
    } else if h_px >= 6 {
        (1, h_px - 1)
    } else {
        (0, h_px)
    }
}

fn span_band_mask(y0: usize, h_px: usize, y_min: usize, y_max: usize) -> u8 {
    let mut bits = 0u8;
    for dy in 0..6 {
        let y = y0 + dy;
        if y >= h_px {
            break;
        }
        if y >= y_min && y < y_max {
            bits |= 1u8 << dy;
        }
    }
    bits
}

/// Evaluates the curve at the left and right horizontal boundaries of pixel column `dx`
/// (`dx`..`dx + 1` out of `active_w`) for analytic slope anti-aliasing. `left` is the right edge
/// already evaluated for column `dx - 1`.
fn sample_col_edges(samples: &[f64], dx: usize, active_w: usize, left: Option<f64>) -> (f64, f64) {
    let n = samples.len();
    if n == 0 {
        return (0.0, 0.0);
    }
    if n == 1 || active_w <= 1 {
        let v = samples[n - 1];
        return (v, v);
    }
    if n <= active_w {
        let eval = |edge: usize| -> f64 {
            let pos = (edge as f64) * ((n - 1) as f64) / (active_w as f64);
            let i0 = (pos.floor() as usize).min(n - 1);
            let i1 = (i0 + 1).min(n - 1);
            let f = pos - (i0 as f64);
            samples[i0] * (1.0 - f) + samples[i1] * f
        };
        (left.unwrap_or_else(|| eval(dx)), eval(dx + 1))
    } else {
        let vc = sample_at(samples, dx, active_w);
        let vl = if dx > 0 {
            0.5 * (sample_at(samples, dx - 1, active_w) + vc)
        } else {
            vc
        };
        let vr = if dx + 1 < active_w {
            0.5 * (vc + sample_at(samples, dx + 1, active_w))
        } else {
            vc
        };
        (vl, vr)
    }
}

/// Exact fraction of pixel row `[yi, yi + 1]` covered by the area graph across a 1px column where
/// the curve transitions linearly between `y_a` (smaller y / higher on screen) and `y_b`.
fn pixel_coverage(yi: i32, y_a: f64, y_b: f64, invert: bool) -> f64 {
    let top = yi as f64;
    let bot = top + 1.0;
    // Area strictly below the line (y >= line(t)) inside [0, 1] x [top, bot].
    let below = if bot <= y_a {
        0.0
    } else if top >= y_b {
        1.0
    } else {
        let dy = y_b - y_a;
        if dy < 1e-6 {
            (bot - y_a).clamp(0.0, 1.0)
        } else {
            let t0 = ((top - y_a) / dy).clamp(0.0, 1.0);
            let t1 = ((bot - y_a) / dy).clamp(0.0, 1.0);
            let y_mid = y_a + 0.5 * dy * (t0 + t1);
            (t0 + (bot - y_mid) * (t1 - t0)).clamp(0.0, 1.0)
        }
    };
    if invert { 1.0 - below } else { below }
}

fn sample_at(samples: &[f64], dx: usize, active_w: usize) -> f64 {
    let n = samples.len();
    if n == 0 {
        return 0.0;
    }
    if n == 1 || active_w <= 1 {
        return samples[n - 1];
    }
    if n <= active_w {
        let pos = (dx as f64) * ((n - 1) as f64) / ((active_w - 1) as f64);
        let i0 = (pos.floor() as usize).min(n - 1);
        let i1 = (i0 + 1).min(n - 1);
        let f = pos - (i0 as f64);
        samples[i0] * (1.0 - f) + samples[i1] * f
    } else {
        let s0 = (dx * n) / active_w;
        let s1 = (((dx + 1) * n) / active_w).max(s0 + 1).min(n);
        samples[s0..s1].iter().copied().fold(0.0_f64, f64::max)
    }
}

fn height_frac(yi: i32, h_px: usize, invert: bool) -> f64 {
    if h_px <= 1 {
        return 1.0;
    }
    let from_base = if invert {
        yi as f64
    } else {
        (h_px as i32 - 1 - yi) as f64
    };
    (from_base / ((h_px - 1) as f64)).clamp(0.0, 1.0)
}

/// Precomputes a 1D vertical error-diffused gradient stop (`0..GRAD_STOPS`) for each pixel row
/// `y = 0..h_px`.
///
/// Every pixel in row `y` shares the exact same stop across all `x`, so horizontal Sixel RLE
/// collapses filled spans to `!{run}{ch}` (~5 bytes instead of raw uncompressed bytes) while
/// 1-pixel vertical transitions between adjacent stops eliminate visible color banding.
fn fill_vertical_stops(out: &mut Vec<usize>, h_px: usize, invert: bool) {
    out.clear();
    out.reserve(h_px);
    let max_stop = (GRAD_STOPS - 1) as f64;
    let mut err = 0.0_f64;
    for y in 0..h_px {
        let target = height_frac(y as i32, h_px, invert) * max_stop + err;
        let stop = (target.round() as isize).clamp(0, (GRAD_STOPS - 1) as isize) as usize;
        err = target - stop as f64;
        out.push(stop);
    }
}

/// Maps `t` in `0.0..=1.0` to the nearest gradient stop index (`0..GRAD_STOPS`) without
/// horizontal jitter so horizontal Sixel RLE stays intact.
fn grad_stop_nearest(t: f64) -> usize {
    let scaled = t.clamp(0.0, 1.0) * (GRAD_STOPS - 1) as f64;
    (scaled.round() as usize).min(GRAD_STOPS - 1)
}

fn fill_register(color: GraphColor, val: f64, v_stop: usize) -> usize {
    match color {
        GraphColor::Height => FILL_BASE + v_stop,
        GraphColor::Value => FILL_BASE + grad_stop_nearest(val),
        GraphColor::Fixed(_) => 1,
        GraphColor::Threshold { at, .. } => {
            if val >= at {
                2
            } else {
                1
            }
        }
        GraphColor::Bands { low_at, .. } => {
            if val > 1.0 {
                2
            } else if val < low_at {
                3
            } else {
                1
            }
        }
    }
}

fn under_register(color: GraphColor, val: f64, v_stop: usize) -> usize {
    match color {
        GraphColor::Height => DARK_BASE + v_stop,
        GraphColor::Value => DARK_BASE + grad_stop_nearest(val),
        GraphColor::Fixed(_) => 4,
        GraphColor::Threshold { at, .. } => {
            if val >= at {
                5
            } else {
                4
            }
        }
        GraphColor::Bands { low_at, .. } => {
            if val > 1.0 {
                5
            } else if val < low_at {
                6
            } else {
                4
            }
        }
    }
}

/// Anti-aliasing register for coverage level `level` (`0` = 25%, `1` = 50%, `2` = 75%).
fn aa_register(color: GraphColor, val: f64, v_stop: usize, level: usize) -> usize {
    let grad_base = match level {
        0 => AA25_BASE,
        1 => AA50_BASE,
        _ => AA75_BASE,
    };
    let fixed_base = match level {
        0 => 7,
        1 => 10,
        _ => 13,
    };
    match color {
        GraphColor::Height => grad_base + v_stop,
        GraphColor::Value => grad_base + grad_stop_nearest(val),
        GraphColor::Fixed(_) => fixed_base,
        GraphColor::Threshold { at, .. } => fixed_base + usize::from(val >= at),
        GraphColor::Bands { low_at, .. } => {
            if val > 1.0 {
                fixed_base + 1
            } else if val < low_at {
                fixed_base + 2
            } else {
                fixed_base
            }
        }
    }
}

/// Appends the decimal digits of `n` (the hot Sixel paths call this tens of thousands of times a
/// frame; `write!` goes through the formatting machinery for each one).
fn push_num(out: &mut Vec<u8>, mut n: usize) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[i..]);
}

/// Appends a Sixel color select (`#reg`).
fn push_select(out: &mut Vec<u8>, reg: usize) {
    out.push(b'#');
    push_num(out, reg);
}

fn emit_palette_reg(out: &mut Vec<u8>, reg: usize, (r, g, b): (u8, u8, u8)) {
    let sr = (u16::from(r) * 100 + 127) / 255;
    let sg = (u16::from(g) * 100 + 127) / 255;
    let sb = (u16::from(b) * 100 + 127) / 255;
    push_select(out, reg);
    out.extend_from_slice(b";2;");
    push_num(out, usize::from(sr));
    out.push(b';');
    push_num(out, usize::from(sg));
    out.push(b';');
    push_num(out, usize::from(sb));
}

fn emit_rle_row(out: &mut Vec<u8>, mask: &[u8]) {
    // Trailing zero-bit pixels (`?`) carry no ink in Sixel and do not need to be emitted.
    let end = mask.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    let mut i = 0;
    while i < end {
        let v = mask[i];
        let mut j = i + 1;
        // Long runs (background, empty stretches of an anti-aliasing register) eight at a time.
        while j + 8 <= end && mask[j..j + 8] == [v; 8] {
            j += 8;
        }
        while j < end && mask[j] == v {
            j += 1;
        }
        let run = j - i;
        let ch = v + 63;
        if run >= 4 {
            out.push(b'!');
            push_num(out, run);
            out.push(ch);
        } else {
            for _ in 0..run {
                out.push(ch);
            }
        }
        i = j;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL: CellPx = CellPx {
        width: 10,
        height: 20,
    };

    #[test]
    fn smooth_gradient_uses_multiple_stops_and_matching_darker_under() {
        let plot = SixelPlot {
            rect: Rect::new(2, 2, 20, 4),
            samples: vec![0.0, 0.0, 0.25, 0.5, 0.85, 0.95, 1.0],
            under: Some(vec![0.0, 0.0, 0.1, 0.3, 0.6, 0.8, 0.9]),
            color: GraphColor::Height,
            invert: false,
            baseline: Some(Color::Rgb(42, 44, 54)),
        };
        let mut enc = Encoder::default();
        let bytes = enc.encode_single(&SixelItem::Graph(plot), CELL);
        let text = std::str::from_utf8(bytes).expect("valid ASCII/UTF-8 Sixel");
        assert!(text.starts_with("\x1bP0;1;0q\"1;1;200;78"));
        assert!(text.ends_with("\x1b\\"));
        // Multiple distinct darker stops (33..=64) emitted as under climbs from 0.1 to 0.9.
        let dark_defs = (DARK_BASE..AA25_BASE)
            .filter(|r| text.contains(&format!("#{r};2;")))
            .count();
        assert!(
            dark_defs >= 8,
            "expected smooth darker gradient, got {dark_defs}"
        );
        // Sloped curve uses anti-aliased transition registers (65..=160) with no bright halo.
        let aa_defs = (AA25_BASE..EXTRA_REG)
            .filter(|r| text.contains(&format!("#{r};2;")))
            .count();
        assert!(
            aa_defs >= 4,
            "expected anti-aliased edge stops, got {aa_defs}"
        );
        assert!(
            text.contains("#0;2;"),
            "opaque theme background register #0 emitted"
        );
        assert!(
            text.contains(&format!("#{EXTRA_REG};2;")),
            "baseline emitted"
        );
        assert_eq!(text.matches('-').count(), 12);
    }

    #[test]
    fn vertical_error_diffusion_blends_smoothly_and_preserves_rle() {
        let mut stops = Vec::new();
        fill_vertical_stops(&mut stops, 360, false);
        assert_eq!(stops.len(), 360);
        assert_eq!(stops[0], GRAD_STOPS - 1);
        assert_eq!(stops[359], 0);
        // Adjacent pixel rows never jump by more than 1 stop, and transitions interleave smoothly.
        for w in stops.windows(2) {
            assert!(w[0].abs_diff(w[1]) <= 1);
        }
        let interleaves = stops
            .windows(3)
            .filter(|w| w[0] != w[1] && w[1] != w[2])
            .count();
        assert!(
            interleaves >= 10,
            "expected smooth 1D vertical dithering transitions, got {interleaves}"
        );

        // Full-height 600x360 GPU graph at 95% load must compress tightly via horizontal RLE
        // (2D Bayer dithering previously bloated this single graph to ~60-80 KB).
        let plot = SixelPlot {
            rect: Rect::new(10, 2, 60, 18),
            samples: vec![0.95; 120],
            under: None,
            color: GraphColor::Height,
            invert: false,
            baseline: Some(Color::Rgb(42, 44, 54)),
        };
        let mut enc = Encoder::default();
        let bytes = enc.encode_single(&SixelItem::Graph(plot), CELL);
        assert!(
            bytes.len() < 4096,
            "expected compact RLE payload < 4 KB for 600x360 graph at 95%, got {} bytes",
            bytes.len()
        );
    }

    #[test]
    fn pixel_coverage_is_exact_for_flat_sloped_and_inverted_edges() {
        // Flat edge halfway through row 10: 50% covered below, 50% covered inverted.
        assert!((pixel_coverage(10, 10.5, 10.5, false) - 0.5).abs() < 1e-6);
        assert!((pixel_coverage(10, 10.5, 10.5, true) - 0.5).abs() < 1e-6);
        // Linear slope across 2 pixel rows [10.0, 12.0]: row 10 gets 0.25, row 11 gets 0.75.
        assert!((pixel_coverage(10, 10.0, 12.0, false) - 0.25).abs() < 1e-6);
        assert!((pixel_coverage(11, 10.0, 12.0, false) - 0.75).abs() < 1e-6);
        assert_eq!(pixel_coverage(9, 10.0, 12.0, false), 0.0);
        assert_eq!(pixel_coverage(12, 10.0, 12.0, false), 1.0);
        // Inverted complements non-inverted coverage identically.
        assert!((pixel_coverage(10, 10.0, 12.0, true) - 0.75).abs() < 1e-6);
        assert!((pixel_coverage(11, 10.0, 12.0, true) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn bars_encode_as_valid_sixel() {
        let mut enc = Encoder::default();
        let m = std::str::from_utf8(enc.encode_single(
            &SixelItem::Meter {
                rect: Rect::new(1, 1, 20, 1),
                value: 0.65,
            },
            CELL,
        ))
        .unwrap()
        .to_string();
        assert!(m.starts_with("\x1bP0;1;0q\"1;1;200;18") && m.ends_with("\x1b\\"));

        let vb = std::str::from_utf8(enc.encode_single(
            &SixelItem::VerticalBar {
                rect: Rect::new(1, 1, 1, 5),
                value: 0.72,
            },
            CELL,
        ))
        .unwrap()
        .to_string();
        assert!(vb.starts_with("\x1bP0;1;0q\"1;1;10;96") && vb.ends_with("\x1b\\"));

        let seg = std::str::from_utf8(enc.encode_single(
            &SixelItem::Segmented {
                rect: Rect::new(1, 1, 30, 1),
                parts: vec![
                    (100, Color::Rgb(78, 184, 176)),
                    (50, Color::Rgb(157, 124, 216)),
                ],
                total: 200,
            },
            CELL,
        ))
        .unwrap()
        .to_string();
        assert!(seg.starts_with("\x1bP0;1;0q\"1;1;300;18") && seg.ends_with("\x1b\\"));
    }

    #[test]
    fn sample_at_interpolates_and_preserves_peaks() {
        assert!((sample_at(&[0.0, 1.0], 1, 3) - 0.5).abs() < 1e-6);
        let s = [0.1, 0.1, 0.95, 0.1, 0.1, 0.1];
        assert!((sample_at(&s, 0, 2) - 0.95).abs() < 1e-6);
    }

    #[test]
    fn recording_queue_lifecycle() {
        begin_frame(false);
        assert!(!is_recording());
        begin_frame(true);
        assert!(is_recording());
        let g = Graph::new(&[0.2, 0.6], GraphColor::Fixed(Color::Rgb(56, 208, 255)))
            .inverted()
            .with_baseline(Color::Rgb(42, 44, 54));
        record_graph(&g, Rect::new(1, 5, 10, 3));
        record_meter(0.5, Rect::new(1, 9, 12, 1));
        record_vertical_bar(0.8, Rect::new(20, 1, 1, 6));
        record_segmented(
            &[(10, Color::Rgb(78, 184, 176))],
            20,
            Rect::new(1, 10, 20, 1),
        );
        let items = take_items();
        assert!(!is_recording());
        assert_eq!(items.len(), 4);
    }

    #[test]
    fn visually_equal_ignores_sub_pixel_changes_only() {
        // Meter 20 cells x 10 px = 200 px wide: 1 px = 0.005.
        let meter = |value| SixelItem::Meter {
            rect: Rect::new(1, 1, 20, 1),
            value,
        };
        assert!(visually_equal(&meter(0.5), &meter(0.5012), CELL));
        assert!(!visually_equal(&meter(0.5), &meter(0.506), CELL));
        assert!(!visually_equal(
            &meter(0.5),
            &SixelItem::Meter {
                rect: Rect::new(1, 2, 20, 1),
                value: 0.5,
            },
            CELL
        ));
        // Zero is never equal to a visible sliver (1 px minimum).
        assert!(!visually_equal(&meter(0.0), &meter(0.0001), CELL));

        // Vertical bar 5 rows x 20 px = 96 px tall (whole bands): 1 px ~ 0.0104.
        let vbar = |value| SixelItem::VerticalBar {
            rect: Rect::new(1, 1, 1, 5),
            value,
        };
        assert!(visually_equal(&vbar(0.72), &vbar(0.723), CELL));
        assert!(!visually_equal(&vbar(0.72), &vbar(0.74), CELL));

        // Segmented 30 cells = 300 px; total 1000 bytes: 1 px ~ 3.3 bytes.
        let seg = |a: u64, b: u64, c: Color| SixelItem::Segmented {
            rect: Rect::new(1, 1, 30, 1),
            parts: vec![(a, Color::Rgb(78, 184, 176)), (b, c)],
            total: 1000,
        };
        let violet = Color::Rgb(157, 124, 216);
        assert!(visually_equal(
            &seg(500, 250, violet),
            &seg(501, 250, violet),
            CELL
        ));
        assert!(!visually_equal(
            &seg(500, 250, violet),
            &seg(520, 250, violet),
            CELL
        ));
        assert!(!visually_equal(
            &seg(500, 250, violet),
            &seg(500, 250, Color::Rgb(255, 0, 0)),
            CELL
        ));

        // Equal pixels encode to equal bytes.
        let mut enc = Encoder::default();
        let a = enc.encode_single(&seg(500, 250, violet), CELL).to_vec();
        assert_eq!(a, enc.encode_single(&seg(501, 250, violet), CELL));
        let m = enc.encode_single(&meter(0.5), CELL).to_vec();
        assert_eq!(m, enc.encode_single(&meter(0.5012), CELL));
    }

    #[test]
    fn keep_shown_adopts_the_drawn_values() {
        let mut cur = SixelItem::Meter {
            rect: Rect::new(1, 1, 20, 1),
            value: 0.5012,
        };
        let shown = SixelItem::Meter {
            rect: Rect::new(1, 1, 20, 1),
            value: 0.5,
        };
        keep_shown(&mut cur, &shown);
        assert_eq!(cur, shown);
    }

    #[test]
    fn frame_encoder_skips_bytes_already_on_screen() {
        let items = [
            SixelItem::Graph(SixelPlot {
                rect: Rect::new(2, 2, 20, 4),
                samples: vec![0.1, 0.5, 0.9],
                under: None,
                color: GraphColor::Height,
                invert: false,
                baseline: None,
            }),
            SixelItem::Meter {
                rect: Rect::new(1, 8, 20, 1),
                value: 0.4,
            },
        ];
        let changed = [true, true];
        let mut enc = Encoder::default();
        let mut out = Vec::new();
        enc.encode_frame_into(&mut out, &items, &changed, &[], CELL, 40);
        assert!(out.starts_with(b"\x1b[3;3H\x1bP0;1;0q"));
        let first = out.len();
        // The same images again: nothing to send.
        enc.encode_frame_into(&mut out, &items, &changed, &[], CELL, 40);
        assert_eq!(out.len(), first);
        // A rect missing from one frame is forgotten, so it is sent again when it returns.
        enc.encode_frame_into(&mut out, &items[..1], &changed, &[], CELL, 40);
        assert_eq!(out.len(), first);
        enc.encode_frame_into(&mut out, &items, &changed, &[], CELL, 40);
        assert!(out.len() > first);
        let second = out.len();
        // After a reset everything is sent.
        enc.reset_cache();
        enc.encode_frame_into(&mut out, &items, &changed, &[], CELL, 40);
        assert_eq!(out.len() - second, first);
    }

    #[test]
    fn a_low_graph_only_resends_the_rows_it_paints() {
        let rect = Rect::new(2, 2, 20, 5);
        let plot = |samples: Vec<f64>| {
            [SixelItem::Graph(SixelPlot {
                rect,
                samples,
                under: None,
                color: GraphColor::Height,
                invert: false,
                baseline: None,
            })]
        };
        let mut enc = Encoder::default();
        let mut frame = |items: &[SixelItem]| {
            let mut out = Vec::new();
            enc.encode_frame_into(&mut out, items, &[true], &[], CELL, 40);
            out
        };
        assert!(frame(&plot(vec![0.02, 0.05])).starts_with(b"\x1b[3;3H"));
        // 5% of 5 rows: only the last one (row 7, 1-based) can change.
        let low = frame(&plot(vec![0.05, 0.02]));
        assert!(
            low.starts_with(b"\x1b[7;3H\x1bP0;1;0q\"1;1;200;18"),
            "{low:?}"
        );
        // A peak repaints from its top, and once more when it is gone.
        assert!(frame(&plot(vec![0.02, 0.5])).starts_with(b"\x1b[5;3H"));
        assert!(frame(&plot(vec![0.02, 0.05])).starts_with(b"\x1b[5;3H"));
        assert!(frame(&plot(vec![0.05, 0.02])).starts_with(b"\x1b[7;3H"));
        // Nothing painted before or after: nothing to send.
        assert!(!frame(&plot(vec![0.0, 0.0])).is_empty());
        assert!(frame(&plot(vec![0.0, 0.0, 0.0])).is_empty());
    }

    #[test]
    fn encoder_steady_state_does_not_allocate() {
        let items = [
            SixelItem::Graph(SixelPlot {
                rect: Rect::new(2, 2, 40, 6),
                samples: (0..80).map(|i| f64::from(i) / 80.0).collect(),
                under: Some(vec![0.2; 80]),
                color: GraphColor::Height,
                invert: false,
                baseline: Some(Color::Rgb(42, 44, 54)),
            }),
            SixelItem::Meter {
                rect: Rect::new(1, 9, 30, 1),
                value: 0.65,
            },
            SixelItem::VerticalBar {
                rect: Rect::new(50, 2, 1, 6),
                value: 0.4,
            },
            SixelItem::Segmented {
                rect: Rect::new(1, 10, 30, 1),
                parts: vec![(300, Color::Rgb(78, 184, 176)), (200, Color::Rgb(1, 2, 3))],
                total: 1000,
            },
        ];
        let mut enc = Encoder::default();
        let mut out = Vec::with_capacity(1 << 16);
        let changed = [true; 4];
        // Two warm-up frames: the two swapped hash lists each get their capacity once.
        for _ in 0..2 {
            enc.encode_frame_into(&mut out, &items, &changed, &[], CELL, 40);
            enc.reset_cache();
            out.clear();
        }
        let ((), n) = crate::alloc_count::allocations(|| {
            enc.encode_frame_into(&mut out, &items, &changed, &[], CELL, 40);
        });
        assert!(!out.is_empty());
        assert_eq!(n, 0, "steady-state Sixel frame allocated {n} time(s)");
    }

    #[test]
    fn keep_existing_frame_records_rects_only() {
        let shown = vec![SixelItem::Meter {
            rect: Rect::new(1, 9, 12, 1),
            value: 0.5,
        }];
        begin_frame_keep_existing();
        assert!(is_recording());
        record_meter(0.7, Rect::new(1, 9, 12, 1));
        assert!(kept_layout_matches(&shown));
        assert!(!is_recording());
        assert!(take_items().is_empty());

        begin_frame_keep_existing();
        record_meter(0.7, Rect::new(1, 10, 12, 1));
        assert!(!kept_layout_matches(&shown));
    }

    #[test]
    fn fuzz_sixel_encoder() {
        let mut enc = Encoder::default();
        let seeds: Vec<Vec<u8>> = vec![
            vec![0, 10, 4, 0, 50, 100, 200, 255],
            vec![1, 20, 6, 3, 0, 0, 255, 0, 128],
            vec![4, 15, 1, 2, 120, 80, 40],
        ];
        crate::fuzz::run("sixel_encoder", &seeds, 128, |_rng, data| {
            if data.len() < 4 {
                return;
            }
            let w = (u16::from(data[1]) % 32).max(1);
            let h = (u16::from(data[2]) % 8).max(1);
            let item = match data[0] % 4 {
                0 => {
                    let color = match data[3] % 5 {
                        0 => GraphColor::Height,
                        1 => GraphColor::Value,
                        2 => GraphColor::Fixed(Color::Rgb(80, 180, 220)),
                        3 => GraphColor::Threshold {
                            base: Color::Rgb(100, 120, 240),
                            alert: Color::Rgb(255, 120, 80),
                            at: 0.6,
                        },
                        _ => GraphColor::Bands {
                            base: Color::Rgb(16, 137, 129),
                            over: Color::Rgb(96, 165, 250),
                            low: Color::Rgb(255, 138, 101),
                            low_at: 0.25,
                        },
                    };
                    let samples: Vec<f64> =
                        data[4..].iter().map(|&b| f64::from(b) / 200.0).collect();
                    SixelItem::Graph(SixelPlot {
                        rect: Rect::new(1, 1, w, h),
                        samples,
                        under: (data[0] & 4 != 0).then(|| vec![0.1, 0.5, 0.9]),
                        color,
                        invert: data[0] & 8 != 0,
                        baseline: (data[0] & 16 != 0).then_some(Color::Rgb(42, 44, 54)),
                    })
                }
                1 => SixelItem::Meter {
                    rect: Rect::new(1, 1, w, 1),
                    value: f64::from(data[3]) / 255.0,
                },
                2 => SixelItem::VerticalBar {
                    rect: Rect::new(1, 1, 1, h),
                    value: f64::from(data[3]) / 255.0,
                },
                _ => {
                    let parts: Vec<(u64, Color)> = data[4..]
                        .iter()
                        .take(8)
                        .map(|&b| (u64::from(b), Color::Rgb(b, b.wrapping_mul(3), 180)))
                        .collect();
                    SixelItem::Segmented {
                        rect: Rect::new(1, 1, w, 1),
                        parts,
                        total: u64::from(data[3]).max(1) * 4,
                    }
                }
            };
            let out = enc.encode_single(&item, CELL);
            assert!(out.starts_with(b"\x1bP0;1;0q"));
            assert!(out.ends_with(b"\x1b\\"));
        });
    }
}

#[cfg(test)]
pub(super) mod properties {
    use super::*;
    use proptest::prelude::*;

    pub(in crate::ui) const W: usize = 40;
    pub(in crate::ui) const H: usize = 16;
    const AT: (u16, u16) = (3, 2);

    /// A screen of pixels (`None` = never painted) that applies cursor moves and Sixel images.
    #[derive(PartialEq)]
    pub(in crate::ui) struct Screen {
        cell: CellPx,
        px: Vec<Option<(usize, usize, usize)>>,
    }

    impl Screen {
        pub(in crate::ui) fn new(cell: CellPx) -> Self {
            let len = W * usize::from(cell.width) * H * usize::from(cell.height);
            Self {
                cell,
                px: vec![None; len],
            }
        }

        /// Forgets the pixels of the cells `from..to`, counted row by row.
        pub(in crate::ui) fn erase(&mut self, from: usize, to: usize) {
            let (cw, ch) = (usize::from(self.cell.width), usize::from(self.cell.height));
            for at in from..to.min(W * H) {
                let (row, x) = (at / W, at % W * cw);
                for y in row * ch..(row + 1) * ch {
                    self.px[y * W * cw + x..][..cw].fill(None);
                }
            }
        }

        /// Returns the cell rows the images touched, as the terminal counts them.
        pub(in crate::ui) fn apply(&mut self, data: &[u8]) -> Vec<std::ops::Range<usize>> {
            let (cw, ch) = (usize::from(self.cell.width), usize::from(self.cell.height));
            let stride = W * cw;
            let mut touched = Vec::new();
            let mut i = 0;
            let num = |i: &mut usize| {
                let mut v = 0;
                while data[*i].is_ascii_digit() {
                    v = v * 10 + usize::from(data[*i] - b'0');
                    *i += 1;
                }
                v
            };
            while i < data.len() {
                assert_eq!(&data[i..i + 2], b"\x1b[");
                i += 2;
                // `SGR 0` before the erased cells.
                if data[i..].starts_with(b"0m") {
                    i += 2;
                    continue;
                }
                let row = num(&mut i) - 1;
                i += 1;
                let col = num(&mut i) - 1;
                assert_eq!(data[i], b'H');
                if data[i + 1] == b' ' {
                    let from = i + 1;
                    i = from + data[from..].iter().take_while(|&&c| c == b' ').count();
                    let (x0, x1) = (col * cw, (col + i - from) * cw);
                    for y in row * ch..(row + 1) * ch {
                        self.px[y * stride + x0..y * stride + x1].fill(None);
                    }
                    continue;
                }
                let head = b"\x1bP0;1;0q\"1;1;";
                assert_eq!(&data[i + 1..i + 1 + head.len()], head);
                i += 1 + head.len();
                let w = num(&mut i);
                i += 1;
                let h = num(&mut i);
                let mut palette = [(0, 0, 0); 256];
                let (mut reg, mut x, mut y) = (0, 0, 0);
                while data[i] != 0x1b {
                    let c = data[i];
                    i += 1;
                    match c {
                        b'#' => {
                            reg = num(&mut i);
                            if data[i] == b';' {
                                i += 3;
                                let r = num(&mut i);
                                i += 1;
                                let g = num(&mut i);
                                i += 1;
                                palette[reg] = (r, g, num(&mut i));
                            }
                        }
                        b'$' => x = 0,
                        b'-' => {
                            x = 0;
                            y += 6;
                        }
                        _ => {
                            let (run, bits) = if c == b'!' {
                                let run = num(&mut i);
                                i += 1;
                                (run, data[i - 1] - 63)
                            } else {
                                (1, c - 63)
                            };
                            assert!(x + run <= w && y + 6 <= h);
                            for (dx, k) in (0..run).flat_map(|dx| (0..6).map(move |k| (dx, k))) {
                                if bits & (1 << k) != 0 {
                                    let at = (row * ch + y + k) * stride + col * cw + x + dx;
                                    self.px[at] = Some(palette[reg]);
                                }
                            }
                            x += run;
                        }
                    }
                }
                i += 2;
                touched.push(row..row + h.div_ceil(ch));
            }
            touched
        }
    }

    fn color() -> impl Strategy<Value = Color> {
        prop_oneof![
            Just(Color::Rgb(80, 180, 220)),
            Just(Color::Rgb(255, 120, 80)),
            Just(Color::Rgb(42, 44, 54)),
        ]
    }

    fn graph_color() -> impl Strategy<Value = GraphColor> {
        prop_oneof![
            Just(GraphColor::Height),
            Just(GraphColor::Value),
            color().prop_map(GraphColor::Fixed),
            (color(), color()).prop_map(|(base, alert)| GraphColor::Threshold {
                base,
                alert,
                at: 0.6
            }),
        ]
    }

    /// Mostly low values, as an idle machine draws them.
    fn samples() -> impl Strategy<Value = Vec<f64>> {
        let v = prop_oneof![
            3 => Just(0.0),
            4 => 0.0..0.1f64,
            2 => 0.0..1.3f64,
        ];
        prop::collection::vec(v, 0..70)
    }

    /// The successive contents of one widget.
    fn item_history() -> impl Strategy<Value = Vec<SixelItem>> {
        let rect = |w, h| Rect::new(AT.0, AT.1, w, h);
        let graph =
            (samples(), prop::option::of(samples()), graph_color()).prop_flat_map(|(s, u, c)| {
                (
                    Just(s),
                    Just(u),
                    Just(c),
                    any::<bool>(),
                    prop::option::of(color()),
                )
            });
        prop_oneof![
            (1..30u16, 1..12u16, prop::collection::vec(graph, 2..6)).prop_map(move |(w, h, v)| {
                v.into_iter()
                    .map(|(samples, under, color, invert, baseline)| {
                        SixelItem::Graph(SixelPlot {
                            rect: rect(w, h),
                            samples,
                            under,
                            color,
                            invert,
                            baseline,
                        })
                    })
                    .collect()
            }),
            (1..30u16, prop::collection::vec(0.0..=1.0f64, 2..6)).prop_map(move |(w, v)| {
                let item = |value| SixelItem::Meter {
                    rect: rect(w, 1),
                    value,
                };
                v.into_iter().map(item).collect()
            }),
            (1..12u16, prop::collection::vec(0.0..=1.0f64, 2..6)).prop_map(move |(h, v)| {
                let item = |value| SixelItem::VerticalBar {
                    rect: rect(1, h),
                    value,
                };
                v.into_iter().map(item).collect()
            }),
            (
                1..30u16,
                prop::collection::vec(prop::collection::vec((0..300u64, color()), 0..5), 2..6)
            )
                .prop_map(move |(w, v)| {
                    let item = |parts| SixelItem::Segmented {
                        rect: rect(w, 1),
                        parts,
                        total: 1000,
                    };
                    v.into_iter().map(item).collect()
                }),
        ]
    }

    proptest! {
        /// A widget that changes size (a text line came or went) leaves nothing of its old size on
        /// screen, not even in the pixel rows under its last whole band.
        #[test]
        fn resized_widget_leaves_no_stale_pixels(
            values in prop::collection::vec(0.0..=1.0f64, 2..70),
            sizes in prop::collection::vec((1..30u16, 1..12u16), 2..6),
            (width, height) in prop_oneof![
                Just((8u16, 16u16)), Just((10, 20)), Just((16, 32)), Just((7, 15)), Just((9, 19))
            ],
        ) {
            let cell = CellPx { width, height };
            let blank = ratatui::buffer::Buffer::empty(Rect::new(0, 0, W as u16, H as u16));
            let (mut enc, mut screen) = (Encoder::default(), Screen::new(cell));
            let (mut shown, mut runs) = (Vec::new(), Vec::new());
            for (w, h) in sizes {
                let items = vec![SixelItem::Graph(SixelPlot {
                    rect: Rect::new(AT.0, AT.1, w, h),
                    samples: values.clone(),
                    under: None,
                    color: GraphColor::Height,
                    invert: false,
                    baseline: None,
                })];
                crate::ui::present::collect_vacated_runs(&shown, &items, &blank, &mut runs);
                let mut out = Vec::new();
                enc.encode_frame_into(&mut out, &items, &[true], &runs, cell, H as u16);
                screen.apply(&out);
                let (mut full, mut whole) = (Vec::new(), Screen::new(cell));
                Encoder::default()
                    .encode_frame_into(&mut full, &items, &[true], &[], cell, H as u16);
                whole.apply(&full);
                prop_assert!(screen == whole, "stale pixels after a resize to {w}x{h}");
                shown = items;
            }
        }

        /// Sending only what changed leaves the same pixels on screen as sending each image
        /// whole, and never touches a text row outside the widget.
        #[test]
        fn partial_updates_match_full_images(
            history in item_history(),
            (width, height) in prop_oneof![
                Just((8u16, 16u16)), Just((10, 20)), Just((16, 32)), Just((7, 15)), Just((9, 19))
            ],
        ) {
            let cell = CellPx { width, height };
            let mut enc = Encoder::default();
            let mut screen = Screen::new(cell);
            for item in &history {
                let items = std::slice::from_ref(item);
                let mut out = Vec::new();
                enc.encode_frame_into(&mut out, items, &[true], &[], cell, H as u16);
                let rect = item.rect();
                for rows in screen.apply(&out) {
                    prop_assert!(rows.start >= usize::from(rect.top()));
                    prop_assert!(rows.end <= usize::from(rect.bottom()));
                }
                let (mut full, mut whole) = (Vec::new(), Screen::new(cell));
                Encoder::default()
                    .encode_frame_into(&mut full, items, &[true], &[], cell, H as u16);
                whole.apply(&full);
                prop_assert!(screen == whole, "pixels differ");
            }
        }
    }
}
