//! Pixel-resolution Sixel renderer for Windows Terminal (`graph_symbols = "sixel"`).
//!
//! Renders both time-series graphs (`Graph`) and precision bars (`Meter`, `VerticalBar`,
//! `Segmented`) as a synchronized frame overlay on top of `ratatui`:
//! - Continuous 32-stop gradients (zero visible color banding);
//! - `under` series (CPU kernel time, real FPS under frame generation) colored as a darker shade
//!   of the exact graph color at that height/column;
//! - Band height floored to `floor(rect.height * cell.height / 6)` so pixels never spill onto
//!   adjacent text rows;
//! - Emits only palette registers actually used in each widget, inside `BeginSynchronizedUpdate` /
//!   `EndSynchronizedUpdate`, with transparent background (`P2 = 1`) over space-erased cells.
//!
//! Zero external crates, 100% safe Rust, zero allocations on non-Sixel paths.

use std::cell::RefCell;
use std::io::Write;

use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::terminal::caps::CellPx;
use crate::ui::theme;
use crate::ui::widgets::{Graph, GraphColor, darker, gradient};

/// Hard caps on pixel dimensions for a single Sixel widget.
const MAX_W_PX: usize = 4096;
const MAX_H_PX: usize = 2048;

/// Number of smooth gradient stops for `Height`/`Value` graphs and gradient bars.
const GRAD_STOPS: usize = 32;

/// Register banks for gradient mode (`Height` / `Value`):
/// - `1..=32`: softened fill gradient;
/// - `33..=64`: matching `darker(...)` gradient for `under` (CPU kernel time);
/// - `65..=96`: bright 2px top-edge contour gradient;
/// - `97`: 1px baseline / empty track.
const FILL_BASE: usize = 1;
const DARK_BASE: usize = FILL_BASE + GRAD_STOPS; // 33
const EDGE_BASE: usize = DARK_BASE + GRAD_STOPS; // 65
const EXTRA_REG: usize = EDGE_BASE + GRAD_STOPS; // 97
const NUM_REGS: usize = EXTRA_REG + 1; // 98 (indices 1..=97)

/// Captured descriptor of one `Graph` widget.
#[derive(Clone, Debug)]
pub struct SixelPlot {
    pub rect: Rect,
    pub samples: Vec<f64>,
    pub under: Option<Vec<f64>>,
    pub color: GraphColor,
    pub invert: bool,
    pub baseline: Option<Color>,
}

/// Any widget recorded into the current frame's Sixel overlay queue.
#[derive(Clone, Debug)]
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
    items: Vec<SixelItem>,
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
        q.items.clear();
    });
}

/// Returns `true` when widgets should record into the Sixel overlay queue instead of drawing
/// Braille/block glyphs.
pub fn is_recording() -> bool {
    QUEUE.with(|q| q.borrow().recording)
}

/// Records the visible right-aligned tail of `graph` into the current frame's Sixel queue.
pub fn record_graph(graph: &Graph<'_>, area: Rect) {
    let slots = usize::from(area.width) * 2;
    if slots == 0 {
        return;
    }
    let scale = if graph.scale.is_finite() && graph.scale > 0.0 {
        graph.scale
    } else {
        1.0
    };
    let tail = tail_slice(graph.samples, slots);
    let samples: Vec<f64> = tail
        .iter()
        .map(|&v| {
            let scaled = v / scale;
            if scaled.is_finite() {
                scaled.max(0.0)
            } else {
                0.0
            }
        })
        .collect();
    let under = graph.under.map(|u| {
        let u_tail = tail_slice(u, slots);
        u_tail
            .iter()
            .map(|&v| {
                let scaled = v / scale;
                if scaled.is_finite() {
                    scaled.max(0.0)
                } else {
                    0.0
                }
            })
            .collect()
    });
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
    if total == 0 {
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
        std::mem::take(&mut q.items)
    })
}

fn tail_slice(s: &[f64], max: usize) -> &[f64] {
    if s.len() > max {
        &s[s.len() - max..]
    } else {
        s
    }
}

fn rgb_u8(c: Color) -> (u8, u8, u8) {
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (128, 128, 128),
    }
}

/// Blends `c` slightly toward the active theme background (22%) so area fills look translucent
/// while the bright 2px top contour stands out crisply on both dark and light themes.
fn fill_shade(c: Color, bg: (u8, u8, u8)) -> (u8, u8, u8) {
    let (r, g, b) = rgb_u8(c);
    let mix = |fg: u8, bgc: u8| ((u16::from(fg) * 78 + u16::from(bgc) * 22) / 100) as u8;
    (mix(r, bg.0), mix(g, bg.1), mix(b, bg.2))
}

fn active_bg_rgb() -> (u8, u8, u8) {
    theme::th().bg.map_or((0x0c, 0x0c, 0x0c), rgb_u8)
}

/// Reusable encoder scratch buffers to keep steady-state Sixel rendering allocation-light.
pub struct Encoder {
    out: Vec<u8>,
    band_buf: Vec<u8>,
    y_top: Vec<i32>,
    y_under: Vec<i32>,
    col_val: Vec<f64>,
    col_active: Vec<bool>,
    masks: Vec<Vec<u8>>,
}

impl Default for Encoder {
    fn default() -> Self {
        Self {
            out: Vec::new(),
            band_buf: Vec::new(),
            y_top: Vec::new(),
            y_under: Vec::new(),
            col_val: Vec::new(),
            col_active: Vec::new(),
            masks: vec![Vec::new(); NUM_REGS],
        }
    }
}

impl Encoder {
    /// Emits erase-spaces + Sixel graphics for all `items` into a single buffer and flushes
    /// stdout. Layout transitions (resize, zoom, tab/modal switches) are cleared via
    /// `terminal.clear()` before `terminal.draw`, so this never writes outside current item rects.
    pub fn flush_frame(&mut self, items: &[SixelItem], cell: CellPx, term_height: u16) {
        self.out.clear();
        // Reset SGR once before clearing cells with spaces so the terminal's true background shows.
        self.out.extend_from_slice(b"\x1b[0m");

        for item in items {
            let rect = item.rect();
            // Never paint on the terminal's bottommost row (footer bar) to avoid Sixel scrolling.
            if rect.bottom() >= term_height || rect.width == 0 || rect.height == 0 {
                continue;
            }
            emit_erase_rect(&mut self.out, rect);
            let _ = write!(self.out, "\x1b[{};{}H", rect.y + 1, rect.x + 1);
            match item {
                SixelItem::Graph(plot) => self.encode_graph_into(plot, cell),
                SixelItem::Meter { rect, value } => self.encode_meter_into(*rect, *value, cell),
                SixelItem::VerticalBar { rect, value } => {
                    self.encode_vertical_bar_into(*rect, *value, cell);
                }
                SixelItem::Segmented { rect, parts, total } => {
                    self.encode_segmented_into(*rect, parts, *total, cell);
                }
            }
        }

        if !self.out.is_empty() {
            let mut stdout = std::io::stdout().lock();
            let _ = stdout.write_all(&self.out);
            let _ = stdout.flush();
        }
    }

    /// Encodes a single `SixelItem` as a standalone Sixel byte sequence (used by tests & fuzzing).
    #[cfg(test)]
    pub fn encode_single(&mut self, item: &SixelItem, cell: CellPx) -> &[u8] {
        self.out.clear();
        match item {
            SixelItem::Graph(plot) => self.encode_graph_into(plot, cell),
            SixelItem::Meter { rect, value } => self.encode_meter_into(*rect, *value, cell),
            SixelItem::VerticalBar { rect, value } => {
                self.encode_vertical_bar_into(*rect, *value, cell);
            }
            SixelItem::Segmented { rect, parts, total } => {
                self.encode_segmented_into(*rect, parts, *total, cell);
            }
        }
        &self.out
    }

    fn prepare_masks(&mut self, max_reg: usize, w_px: usize) {
        for m in &mut self.masks[1..=max_reg] {
            m.clear();
            m.resize(w_px, 0);
        }
    }

    fn finish_sixel(
        &mut self,
        w_px: usize,
        h_px: usize,
        palette: &[(u8, u8, u8)],
        used_global: &[bool],
    ) {
        let _ = write!(self.out, "\x1bP0;1;0q\"1;1;{w_px};{h_px}");
        for (reg, (&used, &rgb)) in used_global.iter().zip(palette.iter()).enumerate().skip(1) {
            if used {
                emit_palette_reg(&mut self.out, reg, rgb);
            }
        }
        self.out.extend_from_slice(&self.band_buf);
        self.out.extend_from_slice(b"\x1b\\");
    }

    fn encode_graph_into(&mut self, plot: &SixelPlot, cell: CellPx) {
        let w_px = (usize::from(plot.rect.width) * usize::from(cell.width)).clamp(1, MAX_W_PX);
        let raw_h_px = (usize::from(plot.rect.height) * usize::from(cell.height)).min(MAX_H_PX);
        // Floor to whole 6-pixel Sixel bands so the image NEVER spills into the text row below.
        let bands = raw_h_px / 6;
        if bands == 0 {
            return;
        }
        let h_px = bands * 6;

        let slots = usize::from(plot.rect.width) * 2;
        let n = plot.samples.len().min(slots);

        self.y_top.clear();
        self.y_top.resize(w_px, -1);
        self.y_under.clear();
        self.y_under.resize(w_px, -1);
        self.col_val.clear();
        self.col_val.resize(w_px, 0.0);
        self.col_active.clear();
        self.col_active.resize(w_px, false);

        if n > 0 && slots > 0 {
            let start_slot = slots - n;
            let x_start = (start_slot * w_px) / slots;
            let active_w = w_px.saturating_sub(x_start);
            let h_max = (h_px.saturating_sub(1)) as f64;
            let under_slice = plot.under.as_deref();

            for dx in 0..active_w {
                let x = x_start + dx;
                let v = sample_at(&plot.samples[plot.samples.len() - n..], dx, active_w);
                self.col_active[x] = true;
                self.col_val[x] = v;
                let clamped = v.clamp(0.0, 1.0);
                if clamped > 0.0 {
                    let h = (clamped * h_max).round() as i32;
                    let h = h.clamp(1, h_px as i32 - 1);
                    self.y_top[x] = if plot.invert {
                        h
                    } else {
                        (h_px as i32 - 1) - h
                    };
                }
                if let Some(u_all) = under_slice {
                    let u_n = u_all.len().min(n);
                    if u_n > 0 {
                        let u_tail = &u_all[u_all.len() - u_n..];
                        let u_start_dx = ((n - u_n) * active_w) / n;
                        if dx >= u_start_dx {
                            let u = sample_at(u_tail, dx - u_start_dx, active_w - u_start_dx)
                                .clamp(0.0, clamped);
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

        let bg = active_bg_rgb();
        let has_baseline = plot.baseline.is_some();
        let mut palette = [(0u8, 0u8, 0u8); NUM_REGS];
        let max_reg: usize;
        let baseline_reg: usize;

        match plot.color {
            GraphColor::Height | GraphColor::Value => {
                for k in 0..GRAD_STOPS {
                    let t = k as f64 / (GRAD_STOPS - 1) as f64;
                    let c = gradient(t);
                    palette[FILL_BASE + k] = fill_shade(c, bg);
                    palette[DARK_BASE + k] = rgb_u8(darker(c));
                    palette[EDGE_BASE + k] = rgb_u8(c);
                }
                baseline_reg = EXTRA_REG;
                max_reg = EXTRA_REG;
            }
            GraphColor::Fixed(c) => {
                palette[1] = fill_shade(c, bg);
                palette[4] = rgb_u8(darker(c));
                palette[7] = rgb_u8(c);
                baseline_reg = 10;
                max_reg = 10;
            }
            GraphColor::Threshold { base, alert, .. } => {
                palette[1] = fill_shade(base, bg);
                palette[2] = fill_shade(alert, bg);
                palette[4] = rgb_u8(darker(base));
                palette[5] = rgb_u8(darker(alert));
                palette[7] = rgb_u8(base);
                palette[8] = rgb_u8(alert);
                baseline_reg = 10;
                max_reg = 10;
            }
            GraphColor::Bands {
                base, over, low, ..
            } => {
                palette[1] = fill_shade(base, bg);
                palette[2] = fill_shade(over, bg);
                palette[3] = fill_shade(low, bg);
                palette[4] = rgb_u8(darker(base));
                palette[5] = rgb_u8(darker(over));
                palette[6] = rgb_u8(darker(low));
                palette[7] = rgb_u8(base);
                palette[8] = rgb_u8(over);
                palette[9] = rgb_u8(low);
                baseline_reg = 10;
                max_reg = 10;
            }
        }
        if let Some(bc) = plot.baseline {
            palette[baseline_reg] = rgb_u8(bc);
        }

        self.prepare_masks(max_reg, w_px);
        self.band_buf.clear();
        let mut used_global = [false; NUM_REGS];
        let base_y = if plot.invert { 0 } else { h_px as i32 - 1 };

        for b in 0..bands {
            let y0 = b * 6;
            let mut any = [false; NUM_REGS];
            for m in &mut self.masks[1..=max_reg] {
                m.fill(0);
            }

            for x in 0..w_px {
                if !self.col_active[x] {
                    continue;
                }
                let yt = self.y_top[x];
                let yu = self.y_under[x];
                let val = self.col_val[x];

                for dy in 0..6 {
                    let y = y0 + dy;
                    if y >= h_px {
                        break;
                    }
                    let yi = y as i32;
                    let bit = 1u8 << dy;

                    if yt < 0 {
                        if has_baseline && yi == base_y {
                            self.masks[baseline_reg][x] |= bit;
                            any[baseline_reg] = true;
                        }
                        continue;
                    }

                    let filled = if plot.invert { yi <= yt } else { yi >= yt };
                    if !filled {
                        continue;
                    }

                    let is_edge = (yi - yt).abs() <= 1;
                    let is_under = yu >= 0 && if plot.invert { yi <= yu } else { yi >= yu };
                    let reg = if is_edge {
                        edge_register(plot.color, val, yi, h_px, plot.invert)
                    } else if is_under {
                        under_register(plot.color, val, yi, h_px, plot.invert)
                    } else {
                        fill_register(plot.color, val, yi, h_px, plot.invert)
                    };
                    self.masks[reg][x] |= bit;
                    any[reg] = true;
                }
            }

            let mut first = true;
            for reg in 1..=max_reg {
                if !any[reg] {
                    continue;
                }
                used_global[reg] = true;
                if !first {
                    self.band_buf.push(b'$');
                }
                first = false;
                let _ = write!(self.band_buf, "#{reg}");
                emit_rle_row(&mut self.band_buf, &self.masks[reg]);
            }
            if b + 1 < bands {
                self.band_buf.push(b'-');
            }
        }

        self.finish_sixel(w_px, h_px, &palette[..=max_reg], &used_global[..=max_reg]);
    }

    fn encode_meter_into(&mut self, rect: Rect, value: f64, cell: CellPx) {
        let w_px = (usize::from(rect.width) * usize::from(cell.width)).clamp(1, MAX_W_PX);
        let raw_h_px = (usize::from(rect.height) * usize::from(cell.height)).min(MAX_H_PX);
        let bands = raw_h_px / 6;
        if bands == 0 {
            return;
        }
        let h_px = bands * 6;
        let fill_px = if value <= 0.0 {
            0
        } else {
            ((value * w_px as f64).round() as usize).clamp(1, w_px)
        };

        let dim_reg = GRAD_STOPS + 1;
        let mut palette = [(0u8, 0u8, 0u8); GRAD_STOPS + 2];
        for k in 0..GRAD_STOPS {
            let t = k as f64 / (GRAD_STOPS - 1) as f64;
            palette[1 + k] = rgb_u8(gradient(t));
        }
        palette[dim_reg] = rgb_u8(theme::th().dim);

        let (y_min, y_max) = bar_vertical_span(h_px);
        self.prepare_masks(dim_reg, w_px);
        self.band_buf.clear();
        let mut used_global = [false; GRAD_STOPS + 2];

        for b in 0..bands {
            let y0 = b * 6;
            let row_bits = span_band_mask(y0, h_px, y_min, y_max);
            if row_bits != 0 {
                let mut any = [false; GRAD_STOPS + 2];
                for m in &mut self.masks[1..=dim_reg] {
                    m.fill(0);
                }
                let denom = w_px.saturating_sub(1).max(1) as f64;
                for x in 0..fill_px {
                    let stop = ((x as f64 / denom) * (GRAD_STOPS - 1) as f64).round() as usize;
                    let reg = 1 + stop.min(GRAD_STOPS - 1);
                    if let Some(slot) = self.masks[reg].get_mut(x) {
                        *slot = row_bits;
                    }
                    any[reg] = true;
                }
                if fill_px < w_px {
                    self.masks[dim_reg][fill_px..w_px].fill(row_bits);
                    any[dim_reg] = true;
                }
                let mut first = true;
                for reg in 1..=dim_reg {
                    if !any[reg] {
                        continue;
                    }
                    used_global[reg] = true;
                    if !first {
                        self.band_buf.push(b'$');
                    }
                    first = false;
                    let _ = write!(self.band_buf, "#{reg}");
                    emit_rle_row(&mut self.band_buf, &self.masks[reg]);
                }
            }
            if b + 1 < bands {
                self.band_buf.push(b'-');
            }
        }

        self.finish_sixel(w_px, h_px, &palette, &used_global);
    }

    fn encode_vertical_bar_into(&mut self, rect: Rect, value: f64, cell: CellPx) {
        let w_px = (usize::from(rect.width) * usize::from(cell.width)).clamp(1, MAX_W_PX);
        let raw_h_px = (usize::from(rect.height) * usize::from(cell.height)).min(MAX_H_PX);
        let bands = raw_h_px / 6;
        if bands == 0 {
            return;
        }
        let h_px = bands * 6;
        let fill_px = if value <= 0.0 {
            0
        } else {
            ((value * h_px as f64).round() as usize).clamp(1, h_px)
        };
        let fill_top_y = h_px.saturating_sub(fill_px);

        // Leave clean 2px horizontal side margins inside narrow 1-column thermometer bars.
        let pad_x = if w_px >= 6 { 2 } else { 0 };
        let x0 = pad_x;
        let x1 = w_px.saturating_sub(pad_x).max(x0 + 1);

        let dim_reg = GRAD_STOPS + 1;
        let mut palette = [(0u8, 0u8, 0u8); GRAD_STOPS + 2];
        for k in 0..GRAD_STOPS {
            let t = k as f64 / (GRAD_STOPS - 1) as f64;
            palette[1 + k] = rgb_u8(gradient(t));
        }
        palette[dim_reg] = rgb_u8(theme::th().dim);

        self.prepare_masks(dim_reg, w_px);
        self.band_buf.clear();
        let mut used_global = [false; GRAD_STOPS + 2];

        for b in 0..bands {
            let y0 = b * 6;
            let mut any = [false; GRAD_STOPS + 2];
            for m in &mut self.masks[1..=dim_reg] {
                m.fill(0);
            }
            for dy in 0..6 {
                let y = y0 + dy;
                if y >= h_px {
                    break;
                }
                let bit = 1u8 << dy;
                let reg = if y >= fill_top_y {
                    let t = height_frac(y as i32, h_px, false);
                    1 + ((t * (GRAD_STOPS - 1) as f64).round() as usize).min(GRAD_STOPS - 1)
                } else {
                    dim_reg
                };
                for slot in &mut self.masks[reg][x0..x1] {
                    *slot |= bit;
                }
                any[reg] = true;
            }
            let mut first = true;
            for reg in 1..=dim_reg {
                if !any[reg] {
                    continue;
                }
                used_global[reg] = true;
                if !first {
                    self.band_buf.push(b'$');
                }
                first = false;
                let _ = write!(self.band_buf, "#{reg}");
                emit_rle_row(&mut self.band_buf, &self.masks[reg]);
            }
            if b + 1 < bands {
                self.band_buf.push(b'-');
            }
        }

        self.finish_sixel(w_px, h_px, &palette, &used_global);
    }

    fn encode_segmented_into(
        &mut self,
        rect: Rect,
        parts: &[(u64, Color)],
        total: u64,
        cell: CellPx,
    ) {
        if total == 0 {
            return;
        }
        let w_px = (usize::from(rect.width) * usize::from(cell.width)).clamp(1, MAX_W_PX);
        let raw_h_px = (usize::from(rect.height) * usize::from(cell.height)).min(MAX_H_PX);
        let bands = raw_h_px / 6;
        if bands == 0 {
            return;
        }
        let h_px = bands * 6;

        // Up to 16 distinct parts + 1 dim empty-track register.
        let n_parts = parts.len().min(16);
        let dim_reg = n_parts + 1;
        let mut palette = [(0u8, 0u8, 0u8); 18];
        for (idx, &(_, color)) in parts.iter().take(n_parts).enumerate() {
            palette[1 + idx] = rgb_u8(color);
        }
        palette[dim_reg] = rgb_u8(theme::th().dim);

        // Compute pixel spans with 1px minimum for non-zero parts so small categories stay visible.
        let mut col_reg = vec![dim_reg; w_px];
        let mut acc_bytes = 0u64;
        let mut cursor_x = 0usize;
        for (idx, &(bytes, _)) in parts.iter().take(n_parts).enumerate() {
            if bytes == 0 || cursor_x >= w_px {
                continue;
            }
            acc_bytes = acc_bytes.saturating_add(bytes);
            let target_x = ((acc_bytes as f64 / total as f64) * w_px as f64)
                .round()
                .clamp(0.0, w_px as f64) as usize;
            let end_x = target_x.max(cursor_x + 1).min(w_px);
            col_reg[cursor_x..end_x].fill(1 + idx);
            cursor_x = end_x;
        }

        let (y_min, y_max) = bar_vertical_span(h_px);
        self.prepare_masks(dim_reg, w_px);
        self.band_buf.clear();
        let mut used_global = [false; 18];

        for b in 0..bands {
            let y0 = b * 6;
            let row_bits = span_band_mask(y0, h_px, y_min, y_max);
            if row_bits != 0 {
                let mut any = [false; 18];
                for m in &mut self.masks[1..=dim_reg] {
                    m.fill(0);
                }
                for (x, &reg) in col_reg.iter().enumerate() {
                    self.masks[reg][x] = row_bits;
                    any[reg] = true;
                }
                let mut first = true;
                for reg in 1..=dim_reg {
                    if !any[reg] {
                        continue;
                    }
                    used_global[reg] = true;
                    if !first {
                        self.band_buf.push(b'$');
                    }
                    first = false;
                    let _ = write!(self.band_buf, "#{reg}");
                    emit_rle_row(&mut self.band_buf, &self.masks[reg]);
                }
            }
            if b + 1 < bands {
                self.band_buf.push(b'-');
            }
        }

        self.finish_sixel(w_px, h_px, &palette[..=dim_reg], &used_global[..=dim_reg]);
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

fn grad_stop(t: f64) -> usize {
    ((t.clamp(0.0, 1.0) * (GRAD_STOPS - 1) as f64).round() as usize).min(GRAD_STOPS - 1)
}

fn fill_register(color: GraphColor, val: f64, yi: i32, h_px: usize, invert: bool) -> usize {
    match color {
        GraphColor::Height => FILL_BASE + grad_stop(height_frac(yi, h_px, invert)),
        GraphColor::Value => FILL_BASE + grad_stop(val),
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

fn under_register(color: GraphColor, val: f64, yi: i32, h_px: usize, invert: bool) -> usize {
    match color {
        GraphColor::Height => DARK_BASE + grad_stop(height_frac(yi, h_px, invert)),
        GraphColor::Value => DARK_BASE + grad_stop(val),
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

fn edge_register(color: GraphColor, val: f64, yi: i32, h_px: usize, invert: bool) -> usize {
    match color {
        GraphColor::Height => EDGE_BASE + grad_stop(height_frac(yi, h_px, invert)),
        GraphColor::Value => EDGE_BASE + grad_stop(val),
        GraphColor::Fixed(_) => 7,
        GraphColor::Threshold { at, .. } => {
            if val >= at {
                8
            } else {
                7
            }
        }
        GraphColor::Bands { low_at, .. } => {
            if val > 1.0 {
                8
            } else if val < low_at {
                9
            } else {
                7
            }
        }
    }
}

fn emit_palette_reg(out: &mut Vec<u8>, reg: usize, (r, g, b): (u8, u8, u8)) {
    let sr = (u16::from(r) * 100) / 255;
    let sg = (u16::from(g) * 100) / 255;
    let sb = (u16::from(b) * 100) / 255;
    let _ = write!(out, "#{reg};2;{sr};{sg};{sb}");
}

fn emit_rle_row(out: &mut Vec<u8>, mask: &[u8]) {
    let mut i = 0;
    while i < mask.len() {
        let v = mask[i];
        let mut j = i + 1;
        while j < mask.len() && mask[j] == v {
            j += 1;
        }
        let run = j - i;
        let ch = v + 63;
        if run >= 4 {
            let _ = write!(out, "!{run}");
            out.push(ch);
        } else {
            for _ in 0..run {
                out.push(ch);
            }
        }
        i = j;
    }
}

fn emit_erase_rect(out: &mut Vec<u8>, r: Rect) {
    if r.width == 0 || r.height == 0 {
        return;
    }
    let w = usize::from(r.width);
    for row in r.top()..r.bottom() {
        let _ = write!(out, "\x1b[{};{}H", row + 1, r.x + 1);
        out.resize(out.len() + w, b' ');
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
            samples: vec![0.0, 0.25, 0.5, 0.85, 0.95, 1.0],
            under: Some(vec![0.0, 0.1, 0.3, 0.6, 0.8, 0.9]),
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
        let dark_defs = (DARK_BASE..EDGE_BASE)
            .filter(|r| text.contains(&format!("#{r};2;")))
            .count();
        assert!(
            dark_defs >= 8,
            "expected smooth darker gradient, got {dark_defs}"
        );
        assert!(
            text.contains(&format!("#{EXTRA_REG};2;")),
            "baseline emitted"
        );
        assert_eq!(text.matches('-').count(), 12);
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
