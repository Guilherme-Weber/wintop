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
//! - Per-item diffing so unchanged widgets emit zero bytes on steady-state refreshes;
//! - `under` series (CPU kernel time, real FPS under frame generation) colored as a darker shade
//!   of the exact graph color at that height/column;
//! - Band height floored to `floor(rect.height * cell.height / 6)` so pixels never spill onto
//!   adjacent text rows;
//! - Emits only palette registers actually used in each widget, inside `BeginSynchronizedUpdate` /
//!   `EndSynchronizedUpdate`.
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

/// Reusable encoder scratch buffers to keep steady-state Sixel rendering allocation-light.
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
    used_band_regs: Vec<usize>,
    masks: Vec<Vec<u8>>,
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
            masks: vec![Vec::new(); NUM_REGS],
        }
    }
}

impl Encoder {
    /// Emits Sixel graphics for changed `items` into a single buffer and flushes stdout.
    ///
    /// Every widget paints its own opaque `#0` theme background pixel-for-pixel so updating an
    /// existing graph never flashes black. Unchanged items (`changed[i] == false`) emit zero
    /// bytes. Only vacated blank cells (`erase_runs`: `(x, y, width)`) are space-erased.
    pub fn flush_frame(
        &mut self,
        items: &[SixelItem],
        changed: &[bool],
        erase_runs: &[(u16, u16, u16)],
        cell: CellPx,
        term_height: u16,
    ) {
        self.out.clear();
        if !erase_runs.is_empty() {
            self.out.extend_from_slice(b"\x1b[0m");
            for &(x, y, w) in erase_runs {
                if y < term_height && w > 0 {
                    let _ = write!(self.out, "\x1b[{};{}H", y + 1, x + 1);
                    self.out.resize(self.out.len() + usize::from(w), b' ');
                }
            }
        }

        for (idx, item) in items.iter().enumerate() {
            if changed.get(idx).copied() == Some(false) {
                continue;
            }
            let rect = item.rect();
            // Never paint on the terminal's bottommost row (footer bar) to avoid Sixel scrolling.
            if rect.bottom() >= term_height || rect.width == 0 || rect.height == 0 {
                continue;
            }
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
        for m in &mut self.masks[0..=max_reg] {
            m.clear();
            m.resize(w_px, 0);
        }
        self.painted.clear();
        self.painted.resize(w_px, 0);
    }

    fn finish_sixel(
        &mut self,
        w_px: usize,
        h_px: usize,
        palette: &[(u8, u8, u8)],
        used_global: &[bool],
    ) {
        let _ = write!(self.out, "\x1bP0;1;0q\"1;1;{w_px};{h_px}");
        for (reg, (&used, &rgb)) in used_global.iter().zip(palette.iter()).enumerate() {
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

            for dx in 0..active_w {
                let x = x_start + dx;
                let (v_l, v_r) = sample_col_edges(tail, dx, active_w);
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

        let bg = active_bg_rgb();
        let has_baseline = plot.baseline.is_some();
        let mut palette = [(0u8, 0u8, 0u8); NUM_REGS];
        palette[0] = bg;
        let max_reg: usize;
        let baseline_reg: usize;

        match plot.color {
            GraphColor::Height | GraphColor::Value => {
                for k in 0..GRAD_STOPS {
                    let t = k as f64 / (GRAD_STOPS - 1) as f64;
                    let c = gradient(t);
                    let rgb = rgb_u8(c);
                    palette[FILL_BASE + k] = rgb;
                    palette[DARK_BASE + k] = rgb_u8(darker(c));
                    palette[AA25_BASE + k] = blend_bg(rgb, bg, 25);
                    palette[AA50_BASE + k] = blend_bg(rgb, bg, 50);
                    palette[AA75_BASE + k] = blend_bg(rgb, bg, 75);
                }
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

        self.prepare_masks(max_reg, w_px);
        self.band_buf.clear();
        if matches!(plot.color, GraphColor::Height) {
            fill_vertical_stops(&mut self.row_stop, h_px, plot.invert);
        }
        let mut used_global = [false; NUM_REGS];
        let base_y = if plot.invert { 0 } else { h_px as i32 - 1 };

        for b in 0..bands {
            let y0 = b * 6;
            let mut any = [false; NUM_REGS];
            self.used_band_regs.clear();
            self.painted.fill(0);

            for x in 0..w_px {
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
                let base_in_band = has_baseline && (y0..band_end).contains(&(base_y as usize));
                if band_empty && !base_in_band {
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
                        if has_baseline && yi == base_y {
                            self.masks[baseline_reg][x] |= bit;
                            self.painted[x] |= bit;
                            if !any[baseline_reg] {
                                any[baseline_reg] = true;
                                self.used_band_regs.push(baseline_reg);
                            }
                        }
                        continue;
                    }

                    let cov = pixel_coverage(yi, ya, yb, plot.invert);
                    if cov < 0.125 {
                        if has_baseline && yi == base_y {
                            self.masks[baseline_reg][x] |= bit;
                            self.painted[x] |= bit;
                            if !any[baseline_reg] {
                                any[baseline_reg] = true;
                                self.used_band_regs.push(baseline_reg);
                            }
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
                    self.masks[reg][x] |= bit;
                    self.painted[x] |= bit;
                    if !any[reg] {
                        any[reg] = true;
                        self.used_band_regs.push(reg);
                    }
                }
            }

            // Fill every unpainted pixel in the 6px band with opaque background register `#0`
            // so overwriting an existing graph replaces stale pixels without flashing black.
            for (x, &p) in self.painted.iter().enumerate() {
                let bg_bits = 0x3f & !p;
                if bg_bits != 0 {
                    self.masks[0][x] = bg_bits;
                    if !any[0] {
                        any[0] = true;
                        self.used_band_regs.push(0);
                    }
                }
            }

            self.used_band_regs.sort_unstable();
            for (idx, &reg) in self.used_band_regs.iter().enumerate() {
                used_global[reg] = true;
                if idx > 0 {
                    self.band_buf.push(b'$');
                }
                push_select(&mut self.band_buf, reg);
                emit_rle_row(&mut self.band_buf, &self.masks[reg]);
                self.masks[reg].fill(0);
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
        palette[0] = active_bg_rgb();
        for k in 0..GRAD_STOPS {
            let t = k as f64 / (GRAD_STOPS - 1) as f64;
            palette[1 + k] = rgb_u8(gradient(t));
        }
        palette[dim_reg] = rgb_u8(theme::th().dim);

        let (y_min, y_max) = bar_vertical_span(h_px);
        self.prepare_masks(dim_reg, w_px);
        self.band_buf.clear();
        let mut used_global = [false; GRAD_STOPS + 2];
        let denom = w_px.saturating_sub(1).max(1) as f64;

        for b in 0..bands {
            let y0 = b * 6;
            let row_bits = span_band_mask(y0, h_px, y_min, y_max);
            let bg_bits = 0x3f & !row_bits;
            let mut any = [false; GRAD_STOPS + 2];
            self.used_band_regs.clear();
            if bg_bits != 0 {
                self.masks[0].fill(bg_bits);
                any[0] = true;
                self.used_band_regs.push(0);
            }
            if row_bits != 0 {
                for x in 0..fill_px {
                    let reg = 1 + grad_stop_nearest(x as f64 / denom);
                    self.masks[reg][x] = row_bits;
                    if !any[reg] {
                        any[reg] = true;
                        self.used_band_regs.push(reg);
                    }
                }
                if fill_px < w_px {
                    self.masks[dim_reg][fill_px..w_px].fill(row_bits);
                    self.used_band_regs.push(dim_reg);
                }
            }
            self.used_band_regs.sort_unstable();
            for (idx, &reg) in self.used_band_regs.iter().enumerate() {
                used_global[reg] = true;
                if idx > 0 {
                    self.band_buf.push(b'$');
                }
                push_select(&mut self.band_buf, reg);
                emit_rle_row(&mut self.band_buf, &self.masks[reg]);
                self.masks[reg].fill(0);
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
        palette[0] = active_bg_rgb();
        for k in 0..GRAD_STOPS {
            let t = k as f64 / (GRAD_STOPS - 1) as f64;
            palette[1 + k] = rgb_u8(gradient(t));
        }
        palette[dim_reg] = rgb_u8(theme::th().dim);

        self.prepare_masks(dim_reg, w_px);
        self.band_buf.clear();
        fill_vertical_stops(&mut self.row_stop, h_px, false);
        let mut used_global = [false; GRAD_STOPS + 2];

        for b in 0..bands {
            let y0 = b * 6;
            let mut any = [false; GRAD_STOPS + 2];
            self.used_band_regs.clear();
            if x0 > 0 {
                self.masks[0][..x0].fill(0x3f);
                any[0] = true;
                self.used_band_regs.push(0);
            }
            if x1 < w_px {
                self.masks[0][x1..w_px].fill(0x3f);
                if !any[0] {
                    any[0] = true;
                    self.used_band_regs.push(0);
                }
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
                for slot in &mut self.masks[reg][x0..x1] {
                    *slot |= bit;
                }
                if !any[reg] {
                    any[reg] = true;
                    self.used_band_regs.push(reg);
                }
            }
            self.used_band_regs.sort_unstable();
            for (idx, &reg) in self.used_band_regs.iter().enumerate() {
                used_global[reg] = true;
                if idx > 0 {
                    self.band_buf.push(b'$');
                }
                push_select(&mut self.band_buf, reg);
                emit_rle_row(&mut self.band_buf, &self.masks[reg]);
                self.masks[reg].fill(0);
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
        palette[0] = active_bg_rgb();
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
            let bg_bits = 0x3f & !row_bits;
            let mut any = [false; 18];
            self.used_band_regs.clear();
            if bg_bits != 0 {
                self.masks[0].fill(bg_bits);
                any[0] = true;
                self.used_band_regs.push(0);
            }
            if row_bits != 0 {
                for (x, &reg) in col_reg.iter().enumerate() {
                    self.masks[reg][x] = row_bits;
                    if !any[reg] {
                        any[reg] = true;
                        self.used_band_regs.push(reg);
                    }
                }
            }
            self.used_band_regs.sort_unstable();
            for (idx, &reg) in self.used_band_regs.iter().enumerate() {
                used_global[reg] = true;
                if idx > 0 {
                    self.band_buf.push(b'$');
                }
                push_select(&mut self.band_buf, reg);
                emit_rle_row(&mut self.band_buf, &self.masks[reg]);
                self.masks[reg].fill(0);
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

/// Evaluates the curve at the left and right horizontal boundaries of pixel column `dx`
/// (`dx`..`dx + 1` out of `active_w`) for analytic slope anti-aliasing.
fn sample_col_edges(samples: &[f64], dx: usize, active_w: usize) -> (f64, f64) {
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
        (eval(dx), eval(dx + 1))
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
