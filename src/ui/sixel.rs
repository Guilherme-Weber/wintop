//! Pixel-resolution Sixel graph renderer for Windows Terminal (`graph_symbols = "sixel"`).
//!
//! Works as a frame overlay synchronized with `ratatui`:
//! - During `terminal.draw(...)`, `Graph::render` leaves its cells blank and records a compact
//!   `SixelPlot` descriptor into a thread-local queue whenever Sixel mode is active and no modal
//!   is open.
//! - Right after `terminal.draw(...)` (inside the same `BeginSynchronizedUpdate` /
//!   `EndSynchronizedUpdate` frame), `flush_frame` erases each plot's cell rect with spaces (so
//!   the previous frame's pixels are completely wiped while keeping `P2 = 1` transparent
//!   background) and emits compact RLE Sixel graphics in a single buffered stdout write.
//!
//! Zero external crates, 100% safe Rust, zero allocations on non-Sixel paths.

use std::cell::RefCell;
use std::io::Write;

use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::terminal::caps::CellPx;
use crate::ui::theme;
use crate::ui::widgets::{Graph, GraphColor, darker, gradient};

/// Hard caps on pixel dimensions for a single graph (guards against pathological sizes).
const MAX_W_PX: usize = 4096;
const MAX_H_PX: usize = 2048;

/// Maximum number of color registers emitted per Sixel graph.
///
/// Register layout:
/// - `1..=5`: 5-stop fill palette (for `Height` vertical gradient or `Value` column gradient),
///   or `1` = base fill, `2` = alert/over fill, `3` = low fill (for `Fixed`/`Threshold`/`Bands`).
/// - `6..=8`: bright top-edge contour stroke(s).
/// - `9`: darker kernel-time fill (`under`).
/// - `10`: 1-pixel baseline axis (`baseline`).
const NUM_SLOTS: usize = 11; // indices 1..=10

/// Captured descriptor of one `Graph` widget to paint as Sixel pixels after `terminal.draw`.
#[derive(Clone, Debug)]
pub struct SixelPlot {
    pub rect: Rect,
    pub samples: Vec<f64>,
    pub under: Option<Vec<f64>>,
    pub color: GraphColor,
    pub invert: bool,
    pub baseline: Option<Color>,
}

#[derive(Default)]
struct FrameQueue {
    recording: bool,
    plots: Vec<SixelPlot>,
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
        q.plots.clear();
    });
}

/// Returns `true` when `Graph::render` should record into the Sixel overlay queue instead of
/// drawing Braille/block glyphs.
pub fn is_recording() -> bool {
    QUEUE.with(|q| q.borrow().recording)
}

/// Records the visible right-aligned tail of `graph` into the current frame's Sixel queue.
pub fn record(graph: &Graph<'_>, area: Rect) {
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
        q.borrow_mut().plots.push(SixelPlot {
            rect: area,
            samples,
            under,
            color: graph.color,
            invert: graph.invert,
            baseline: graph.baseline,
        });
    });
}

/// Takes all recorded plots for the frame just drawn and turns recording off.
pub fn take_plots() -> Vec<SixelPlot> {
    QUEUE.with(|q| {
        let mut q = q.borrow_mut();
        q.recording = false;
        std::mem::take(&mut q.plots)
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

/// Softens a fill color (~78% brightness) so the bright 2px top contour stands out crisply while
/// keeping low-usage curves vibrant on dark backgrounds.
fn soften(c: Color) -> (u8, u8, u8) {
    let (r, g, b) = rgb_u8(c);
    (
        ((u16::from(r) * 78) / 100) as u8,
        ((u16::from(g) * 78) / 100) as u8,
        ((u16::from(b) * 78) / 100) as u8,
    )
}

/// Reusable encoder scratch buffers to keep steady-state Sixel rendering allocation-light.
#[derive(Default)]
pub struct Encoder {
    out: Vec<u8>,
    y_top: Vec<i32>,
    y_under: Vec<i32>,
    col_val: Vec<f64>,
    col_active: Vec<bool>,
    masks: [Vec<u8>; NUM_SLOTS],
}

impl Encoder {
    /// Emits erase-spaces + Sixel graphics for all `plots` (and erases any `stale_rects` no
    /// longer covered) into a single buffer and flushes stdout.
    pub fn flush_frame(
        &mut self,
        plots: &[SixelPlot],
        stale_rects: &[Rect],
        cell: CellPx,
        term_height: u16,
    ) {
        self.out.clear();
        // Reset SGR once before clearing cells with spaces so the terminal's true background shows.
        self.out.extend_from_slice(b"\x1b[0m");

        for &r in stale_rects {
            if !plots.iter().any(|p| p.rect == r) {
                emit_erase_rect(&mut self.out, r);
            }
        }

        for plot in plots {
            // Never paint on the terminal's bottommost row (footer bar) to avoid Sixel scrolling.
            if plot.rect.bottom() >= term_height || plot.rect.width == 0 || plot.rect.height == 0 {
                continue;
            }
            emit_erase_rect(&mut self.out, plot.rect);
            let _ = write!(self.out, "\x1b[{};{}H", plot.rect.y + 1, plot.rect.x + 1);
            self.encode_plot_into(plot, cell);
        }

        if !self.out.is_empty() {
            let mut stdout = std::io::stdout().lock();
            let _ = stdout.write_all(&self.out);
            let _ = stdout.flush();
        }
    }

    /// Encodes a single `SixelPlot` as a standalone Sixel byte sequence (used by tests & fuzzing).
    #[cfg(test)]
    pub fn encode_single(&mut self, plot: &SixelPlot, cell: CellPx) -> &[u8] {
        self.out.clear();
        self.encode_plot_into(plot, cell);
        &self.out
    }

    fn encode_plot_into(&mut self, plot: &SixelPlot, cell: CellPx) {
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

        // Right-aligned mapping: if `n < slots`, leave the left portion empty like Braille `Graph`.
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
                        // Align `under` to the right edge of the active span just like `samples`.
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

        // Build palette for this plot's `GraphColor`.
        let mut palette = [(0u8, 0u8, 0u8); NUM_SLOTS];
        let th = theme::th();
        let has_under = plot.under.is_some();
        let has_baseline = plot.baseline.is_some();

        match plot.color {
            GraphColor::Height | GraphColor::Value => {
                // 5-stop gradient fill (1..=5) + 3 bright top-edge stops (6=low, 7=mid, 8=high)
                for (k, t) in [0.0, 0.25, 0.5, 0.75, 1.0].into_iter().enumerate() {
                    palette[1 + k] = soften(gradient(t));
                }
                palette[6] = rgb_u8(th.low);
                palette[7] = rgb_u8(th.mid);
                palette[8] = rgb_u8(th.high);
                if has_under {
                    palette[9] = rgb_u8(darker(th.low));
                }
            }
            GraphColor::Fixed(c) => {
                palette[1] = soften(c);
                palette[6] = rgb_u8(c);
                if has_under {
                    palette[9] = rgb_u8(darker(c));
                }
            }
            GraphColor::Threshold { base, alert, .. } => {
                palette[1] = soften(base);
                palette[2] = soften(alert);
                palette[6] = rgb_u8(base);
                palette[7] = rgb_u8(alert);
                if has_under {
                    palette[9] = rgb_u8(darker(base));
                }
            }
            GraphColor::Bands {
                base, over, low, ..
            } => {
                palette[1] = soften(base);
                palette[2] = soften(over);
                palette[3] = soften(low);
                palette[6] = rgb_u8(base);
                palette[7] = rgb_u8(over);
                palette[8] = rgb_u8(low);
                if has_under {
                    palette[9] = rgb_u8(darker(base));
                }
            }
        }
        if let Some(bc) = plot.baseline {
            palette[10] = rgb_u8(bc);
        }

        // Header: DCS P1=0 ; P2=1 (transparent background) ; P3=0 q  "1;1;<w>;<h>
        let _ = write!(self.out, "\x1bP0;1;0q\"1;1;{w_px};{h_px}");
        // Define only registers that can be referenced by this GraphColor.
        let used_regs: &[usize] = match plot.color {
            GraphColor::Height | GraphColor::Value => &[1, 2, 3, 4, 5, 6, 7, 8],
            GraphColor::Fixed(_) => &[1, 6],
            GraphColor::Threshold { .. } => &[1, 2, 6, 7],
            GraphColor::Bands { .. } => &[1, 2, 3, 6, 7, 8],
        };
        for &reg in used_regs {
            emit_palette_reg(&mut self.out, reg, palette[reg]);
        }
        if has_under {
            emit_palette_reg(&mut self.out, 9, palette[9]);
        }
        if has_baseline {
            emit_palette_reg(&mut self.out, 10, palette[10]);
        }

        for m in &mut self.masks {
            m.clear();
            m.resize(w_px, 0);
        }

        let base_y = if plot.invert { 0 } else { h_px as i32 - 1 };

        for b in 0..bands {
            let y0 = b * 6;
            let mut any = [false; NUM_SLOTS];
            for m in &mut self.masks[1..] {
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
                        // Zero sample: light up 1px baseline if requested.
                        if has_baseline && yi == base_y {
                            self.masks[10][x] |= bit;
                            any[10] = true;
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
                        9
                    } else {
                        fill_register(plot.color, val, yi, h_px, plot.invert)
                    };
                    self.masks[reg][x] |= bit;
                    any[reg] = true;
                }
            }

            let mut first = true;
            for reg in 1..NUM_SLOTS {
                if !any[reg] {
                    continue;
                }
                if !first {
                    self.out.push(b'$');
                }
                first = false;
                let _ = write!(self.out, "#{reg}");
                emit_rle_row(&mut self.out, &self.masks[reg]);
            }
            if b + 1 < bands {
                self.out.push(b'-');
            }
        }
        self.out.extend_from_slice(b"\x1b\\");
    }
}

/// Evaluates the sample series at pixel column `dx` within `active_w`:
/// - Linearly interpolates when `active_w > samples.len()` for smooth curves;
/// - Peak-preserving max-pools when `samples.len() > active_w` so spikes never disappear.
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

fn fill_register(color: GraphColor, val: f64, yi: i32, h_px: usize, invert: bool) -> usize {
    match color {
        GraphColor::Height => {
            let t = height_frac(yi, h_px, invert);
            1 + ((t * 4.0).round() as usize).min(4)
        }
        GraphColor::Value => {
            let t = val.clamp(0.0, 1.0);
            1 + ((t * 4.0).round() as usize).min(4)
        }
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

fn edge_register(color: GraphColor, val: f64, yi: i32, h_px: usize, invert: bool) -> usize {
    match color {
        GraphColor::Height => {
            let t = height_frac(yi, h_px, invert);
            if t >= 0.70 {
                8
            } else if t >= 0.35 {
                7
            } else {
                6
            }
        }
        GraphColor::Value => {
            let t = val.clamp(0.0, 1.0);
            if t >= 0.70 {
                8
            } else if t >= 0.35 {
                7
            } else {
                6
            }
        }
        GraphColor::Fixed(_) => 6,
        GraphColor::Threshold { at, .. } => {
            if val >= at {
                7
            } else {
                6
            }
        }
        GraphColor::Bands { low_at, .. } => {
            if val > 1.0 {
                7
            } else if val < low_at {
                8
            } else {
                6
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

    #[test]
    fn encodes_valid_sixel_with_rle_and_transparent_bg() {
        let plot = SixelPlot {
            rect: Rect::new(2, 2, 20, 4),
            samples: vec![0.0, 0.25, 0.5, 0.85, 0.4, 0.9],
            under: Some(vec![0.0, 0.1, 0.2, 0.3, 0.15, 0.25]),
            color: GraphColor::Height,
            invert: false,
            baseline: Some(Color::Rgb(42, 44, 54)),
        };
        let mut enc = Encoder::default();
        let bytes = enc.encode_single(
            &plot,
            CellPx {
                width: 10,
                height: 20,
            },
        );
        let text = std::str::from_utf8(bytes).expect("valid ASCII/UTF-8 Sixel");
        assert!(text.starts_with("\x1bP0;1;0q\"1;1;200;78"));
        assert!(text.ends_with("\x1b\\"));
        assert!(text.contains("#9;2;"), "kernel register emitted");
        assert!(text.contains("#10;2;"), "baseline register emitted");
        assert!(text.contains('!'), "RLE compression active");
        // Verify all 13 sixel bands (floor(80/6) = 13 -> 12 '-' separators, 78 px <= 80 px).
        assert_eq!(text.matches('-').count(), 12);
    }

    #[test]
    fn sample_at_interpolates_and_preserves_peaks() {
        // Upsampling: linear interpolation halfway between 0.0 and 1.0 is 0.5.
        assert!((sample_at(&[0.0, 1.0], 1, 3) - 0.5).abs() < 1e-6);
        // Downsampling: spike at index 2 is preserved.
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
        record(&g, Rect::new(1, 5, 10, 3));
        let plots = take_plots();
        assert!(!is_recording());
        assert_eq!(plots.len(), 1);
        assert!(plots[0].invert);
        assert_eq!(plots[0].samples, vec![0.2, 0.6]);
    }

    #[test]
    fn fuzz_sixel_encoder() {
        let mut enc = Encoder::default();
        let seeds: Vec<Vec<u8>> = vec![
            vec![0, 10, 4, 0, 50, 100, 200, 255],
            vec![1, 20, 6, 3, 0, 0, 255, 0, 128],
        ];
        crate::fuzz::run("sixel_encoder", &seeds, 128, |_rng, data| {
            if data.len() < 4 {
                return;
            }
            let invert = data[0] & 1 != 0;
            let w = (u16::from(data[1]) % 32).max(1);
            let h = (u16::from(data[2]) % 8).max(1);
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
            let samples: Vec<f64> = data[4..].iter().map(|&b| f64::from(b) / 200.0).collect();
            let plot = SixelPlot {
                rect: Rect::new(1, 1, w, h),
                samples,
                under: (data[0] & 2 != 0).then(|| vec![0.1, 0.2]),
                color,
                invert,
                baseline: (data[0] & 4 != 0).then_some(Color::Rgb(42, 44, 54)),
            };
            let out = enc.encode_single(
                &plot,
                CellPx {
                    width: 10,
                    height: 20,
                },
            );
            assert!(out.starts_with(b"\x1bP0;1;0q"));
            assert!(out.ends_with(b"\x1b\\"));
        });
    }
}
