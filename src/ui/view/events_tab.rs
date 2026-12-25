//! Events tab (`5 Events`): session transition log (GPU throttling, CPU/GPU temperature alerts,
//! game sessions, FPS drops, SMART predicted failures, and low disk space) with category filter
//! and configurable thresholds.

use std::collections::{HashMap, HashSet, VecDeque};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::state::State;
use super::{boxed_subject, label_raw, put, sep, text, wrap};
use crate::fmt::{bytes, num};
use crate::i18n::tr;
use crate::model::{Disk, Fast, Fps, Slow};
use crate::ui::theme::th;
use crate::win::printable;

/// Maximum number of session events kept in the ring buffer.
pub const MAX_EVENTS: usize = 200;

/// Hysteresis (°C) before re-arming a CPU/GPU temperature alert.
const TEMP_HYSTERESIS_C: f64 = 2.0;

/// Free-space alert threshold (%) and hysteresis reset (%).
const DISK_LOW_PCT: f64 = 10.0;
const DISK_OK_PCT: f64 = 12.0;

/// Minimum game warm-up (ms) and cooldown (ms) between FPS drop events.
const FPS_WARMUP_MS: u64 = 5_000;
const FPS_DROP_COOLDOWN_MS: u64 = 10_000;
const FPS_MIN_BASELINE: f64 = 20.0;

/// Event category shown in the log and used for filtering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventCat {
    Gpu,
    Cpu,
    Game,
    Disk,
}

impl EventCat {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Gpu => "GPU",
            Self::Cpu => "CPU",
            Self::Game => "Game",
            Self::Disk => "Disk",
        }
    }

    fn color(self) -> Color {
        match self {
            Self::Gpu => th().accent,
            Self::Cpu => th().title,
            Self::Game => th().game,
            Self::Disk => th().warn,
        }
    }
}

/// Active category filter on the Events tab (`←`/`→`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EventFilter {
    #[default]
    All,
    Gpu,
    Cpu,
    Game,
    Disk,
}

impl EventFilter {
    pub const ALL: [Self; 5] = [Self::All, Self::Gpu, Self::Cpu, Self::Game, Self::Disk];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Gpu => "GPU",
            Self::Cpu => "CPU",
            Self::Game => "Game",
            Self::Disk => "Disk",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::Gpu,
            Self::Gpu => Self::Cpu,
            Self::Cpu => Self::Game,
            Self::Game => Self::Disk,
            Self::Disk => Self::All,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::All => Self::Disk,
            Self::Gpu => Self::All,
            Self::Cpu => Self::Gpu,
            Self::Game => Self::Cpu,
            Self::Disk => Self::Game,
        }
    }

    pub const fn matches(self, cat: EventCat) -> bool {
        match self {
            Self::All => true,
            Self::Gpu => matches!(cat, EventCat::Gpu),
            Self::Cpu => matches!(cat, EventCat::Cpu),
            Self::Game => matches!(cat, EventCat::Game),
            Self::Disk => matches!(cat, EventCat::Disk),
        }
    }
}

/// Visual severity of an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventLevel {
    Info,
    Warn,
    Alert,
}

/// Structured event payload (formatted on draw so live language switches re-render past events).
#[derive(Clone, Debug, PartialEq)]
pub enum EventKind {
    GpuThrottle {
        gpu_index: u32,
        reasons: Vec<&'static str>,
        duration_ms: u64,
        peak_watts: Option<f64>,
    },
    CpuTemp {
        sensor: &'static str,
        peak_c: f64,
        limit_c: u32,
        duration_ms: u64,
    },
    GpuTemp {
        gpu_index: u32,
        peak_c: u32,
        limit_c: u32,
        duration_ms: u64,
    },
    GameStarted {
        name: String,
        api: &'static str,
        res: Option<(u32, u32)>,
        fg: Option<String>,
    },
    GameStopped {
        name: String,
        duration_ms: u64,
    },
    FpsDrop {
        game: String,
        fps: f64,
        avg_fps: f64,
        drop_pct: u32,
    },
    DiskSmart {
        disk: String,
    },
    DiskLowSpace {
        disk: String,
        free_pct: u32,
        free_bytes: u64,
    },
}

/// A single entry in the session event ring.
#[derive(Clone, Debug, PartialEq)]
pub struct EventEntry {
    pub id: u64,
    pub time: String,
    pub cat: EventCat,
    pub level: EventLevel,
    pub kind: EventKind,
}

/// Threshold settings passed from `State` into `EventLog`.
#[derive(Clone, Copy, Debug)]
pub struct AlertThresholds {
    pub cpu_temp_c: u32,
    pub gpu_temp_c: u32,
}

#[derive(Clone, Debug)]
struct ActiveGame {
    pid: u32,
    name: String,
    elapsed_ms: u64,
    avg_fps: f64,
    fps_samples: u32,
    drop_cooldown_ms: u64,
}

/// Session event ring buffer + transition tracker (extends ongoing episodes in place).
#[derive(Default)]
pub struct EventLog {
    entries: VecDeque<EventEntry>,
    next_id: u64,
    /// Bumped on every change to `entries` (drawn lines are cached against it).
    revision: u64,
    /// Ongoing GPU throttle episode event ID per GPU index.
    gpu_throttle_id: HashMap<u32, u64>,
    /// Ongoing CPU temperature episode event ID (`Some(None)` = alerted, entry evicted/cleared).
    cpu_temp_active: Option<Option<u64>>,
    /// Ongoing GPU temperature episode event ID per GPU index.
    gpu_temp_active: HashMap<u32, Option<u64>>,
    /// Disks currently alerted for low free space (< 10%).
    disk_low_active: HashSet<u32>,
    /// Disks currently alerted for SMART predicted failure.
    disk_smart_active: HashSet<u32>,
    /// Currently tracked active game session.
    active_game: Option<ActiveGame>,
}

impl EventLog {
    pub fn entries(&self) -> &VecDeque<EventEntry> {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Clears recorded entries without resetting hardware state flags so ongoing conditions
    /// (e.g. a disk already below 10%) do not immediately re-fire duplicate alerts.
    pub fn clear(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.entries.clear();
        self.gpu_throttle_id.clear();
        if self.cpu_temp_active.is_some() {
            self.cpu_temp_active = Some(None);
        }
        for slot in self.gpu_temp_active.values_mut() {
            *slot = None;
        }
    }

    fn push(&mut self, time: &str, cat: EventCat, level: EventLevel, kind: EventKind) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        self.revision = self.revision.wrapping_add(1);
        if self.entries.len() == MAX_EVENTS {
            self.entries.pop_front();
        }
        let ts = if time.is_empty() { "--:--:--" } else { time };
        self.entries.push_back(EventEntry {
            id,
            time: ts.to_string(),
            cat,
            level,
            kind,
        });
        id
    }

    /// The entry to extend in place (counts as a change: its text will differ).
    fn by_id_mut(&mut self, id: u64) -> Option<&mut EventEntry> {
        self.revision = self.revision.wrapping_add(1);
        self.entries.iter_mut().rev().find(|e| e.id == id)
    }

    /// Processes a fast sample (`push_fast`), updating ongoing episodes and detecting transitions.
    pub fn update_fast(
        &mut self,
        clock: &str,
        step_ms: u64,
        fast: &Fast,
        thresholds: AlertThresholds,
    ) {
        // 1. CPU temperature threshold (with hysteresis).
        if thresholds.cpu_temp_c == 0 {
            self.cpu_temp_active = None;
        } else if let Ok(s) = &fast.cpu_sensors
            && let Ok(t) = &s.tctl
            && t.is_finite()
        {
            let limit = f64::from(thresholds.cpu_temp_c);
            match self.cpu_temp_active {
                None if *t >= limit => {
                    let id = self.push(
                        clock,
                        EventCat::Cpu,
                        EventLevel::Alert,
                        EventKind::CpuTemp {
                            sensor: s.label,
                            peak_c: *t,
                            limit_c: thresholds.cpu_temp_c,
                            duration_ms: step_ms,
                        },
                    );
                    self.cpu_temp_active = Some(Some(id));
                }
                Some(Some(id)) if *t > limit - TEMP_HYSTERESIS_C => {
                    if let Some(entry) = self.by_id_mut(id)
                        && let EventKind::CpuTemp {
                            peak_c,
                            duration_ms,
                            ..
                        } = &mut entry.kind
                    {
                        *peak_c = peak_c.max(*t);
                        *duration_ms = duration_ms.saturating_add(step_ms);
                    }
                }
                Some(_) if *t <= limit - TEMP_HYSTERESIS_C => {
                    self.cpu_temp_active = None;
                }
                _ => {}
            }
        }

        // 2. GPU throttle + GPU temperature threshold.
        if let Ok(gpus) = &fast.gpus {
            for g in gpus {
                // Throttle: ignore "idle" and APU "power cap" (normal STAPM operation).
                let all_reasons = g.throttle.as_deref().unwrap_or_default();
                let active_reasons = || {
                    all_reasons
                        .iter()
                        .copied()
                        .filter(|&r| r != "idle" && !(g.power_is_apu && r == "power cap"))
                };
                let watts = g.power.as_ref().ok().map(|(w, _)| *w);
                if active_reasons().next().is_none() {
                    self.gpu_throttle_id.remove(&g.index);
                } else if let Some(&id) = self.gpu_throttle_id.get(&g.index) {
                    if let Some(entry) = self.by_id_mut(id)
                        && let EventKind::GpuThrottle {
                            reasons,
                            duration_ms,
                            peak_watts,
                            ..
                        } = &mut entry.kind
                    {
                        for r in active_reasons() {
                            if !reasons.contains(&r) {
                                reasons.push(r);
                            }
                        }
                        *duration_ms = duration_ms.saturating_add(step_ms);
                        if let Some(w) = watts {
                            *peak_watts = Some(peak_watts.map_or(w, |p| p.max(w)));
                        }
                    } else {
                        self.gpu_throttle_id.remove(&g.index);
                    }
                } else {
                    let reasons: Vec<&'static str> = active_reasons().collect();
                    let level = if reasons
                        .iter()
                        .any(|r| r.contains("thermal") || r.contains("HW"))
                    {
                        EventLevel::Alert
                    } else {
                        EventLevel::Warn
                    };
                    let id = self.push(
                        clock,
                        EventCat::Gpu,
                        level,
                        EventKind::GpuThrottle {
                            gpu_index: g.index,
                            reasons,
                            duration_ms: step_ms,
                            peak_watts: watts,
                        },
                    );
                    self.gpu_throttle_id.insert(g.index, id);
                }

                // GPU temperature alert (with hysteresis).
                if thresholds.gpu_temp_c == 0 {
                    self.gpu_temp_active.remove(&g.index);
                } else if let Ok(t) = g.temp {
                    let limit = thresholds.gpu_temp_c;
                    let low_bound = limit.saturating_sub(TEMP_HYSTERESIS_C as u32);
                    match self.gpu_temp_active.get(&g.index).copied() {
                        None if t >= limit => {
                            let id = self.push(
                                clock,
                                EventCat::Gpu,
                                EventLevel::Alert,
                                EventKind::GpuTemp {
                                    gpu_index: g.index,
                                    peak_c: t,
                                    limit_c: limit,
                                    duration_ms: step_ms,
                                },
                            );
                            self.gpu_temp_active.insert(g.index, Some(id));
                        }
                        Some(Some(id)) if t > low_bound => {
                            if let Some(entry) = self.by_id_mut(id)
                                && let EventKind::GpuTemp {
                                    peak_c,
                                    duration_ms,
                                    ..
                                } = &mut entry.kind
                            {
                                *peak_c = (*peak_c).max(t);
                                *duration_ms = duration_ms.saturating_add(step_ms);
                            }
                        }
                        Some(_) if t <= low_bound => {
                            self.gpu_temp_active.remove(&g.index);
                        }
                        _ => {}
                    }
                }
            }
            let seen = |k: &u32| gpus.iter().any(|g| g.index == *k);
            self.gpu_throttle_id.retain(|k, _| seen(k));
            self.gpu_temp_active.retain(|k, _| seen(k));
        }

        // 3. Disk low free space (< 10%, re-arms above 12%).
        if let Ok(disks) = &fast.disks {
            for d in disks {
                let Ok((free, total)) = d.free else {
                    continue;
                };
                if total == 0 {
                    continue;
                }
                let pct = (free as f64 / total as f64) * 100.0;
                if pct < DISK_LOW_PCT {
                    if self.disk_low_active.insert(d.number) {
                        self.push(
                            clock,
                            EventCat::Disk,
                            EventLevel::Warn,
                            EventKind::DiskLowSpace {
                                disk: disk_name(d),
                                free_pct: pct.round() as u32,
                                free_bytes: free,
                            },
                        );
                    }
                } else if pct >= DISK_OK_PCT {
                    self.disk_low_active.remove(&d.number);
                }
            }
            self.disk_low_active
                .retain(|n| disks.iter().any(|d| d.number == *n));
        }
    }

    /// Processes a slow sample (`push_slow`) for SMART predicted-failure transitions.
    pub fn update_slow(&mut self, clock: &str, slow: &Slow, disks: Option<&[Disk]>) {
        let Ok(temps) = &slow.disk_temps else {
            return;
        };
        for t in temps {
            if t.health == Ok(true) {
                if self.disk_smart_active.insert(t.number) {
                    let label = disks
                        .and_then(|list| list.iter().find(|d| d.number == t.number))
                        .map_or_else(
                            || {
                                t.model.as_deref().map_or_else(
                                    || format!("Disk {}", t.number),
                                    |m| format!("Disk {} ({m})", t.number),
                                )
                            },
                            disk_name,
                        );
                    self.push(
                        clock,
                        EventCat::Disk,
                        EventLevel::Alert,
                        EventKind::DiskSmart { disk: label },
                    );
                }
            } else if t.health == Ok(false) {
                self.disk_smart_active.remove(&t.number);
            }
        }
        self.disk_smart_active
            .retain(|n| temps.iter().any(|t| t.number == *n));
    }

    /// Processes game state on each fast tick: game start/stop and FPS drops below rolling average.
    pub fn update_game(
        &mut self,
        clock: &str,
        step_ms: u64,
        fps: Option<&Fps>,
        fps_drop_alert_pct: u32,
    ) {
        let game = fps.and_then(|f| f.game.as_ref().ok());
        match game {
            Some(g) => {
                let same = self
                    .active_game
                    .as_ref()
                    .is_some_and(|a| a.pid == g.pid && a.name == g.name);
                if !same {
                    if let Some(prev) = self.active_game.take() {
                        self.push(
                            clock,
                            EventCat::Game,
                            EventLevel::Info,
                            EventKind::GameStopped {
                                name: prev.name,
                                duration_ms: prev.elapsed_ms,
                            },
                        );
                    }
                    let fg = g
                        .framegen
                        .and_then(|fg| fg.ratio_text().map(|r| format!("FG {r}")));
                    self.push(
                        clock,
                        EventCat::Game,
                        EventLevel::Info,
                        EventKind::GameStarted {
                            name: g.name.clone(),
                            api: g.api,
                            res: g.resolution.as_ref().ok().copied(),
                            fg,
                        },
                    );
                    self.active_game = Some(ActiveGame {
                        pid: g.pid,
                        name: g.name.clone(),
                        elapsed_ms: 0,
                        avg_fps: 0.0,
                        fps_samples: 0,
                        drop_cooldown_ms: 0,
                    });
                }
                let drop_event = if let Some(active) = &mut self.active_game {
                    active.elapsed_ms = active.elapsed_ms.saturating_add(step_ms);
                    active.drop_cooldown_ms = active.drop_cooldown_ms.saturating_sub(step_ms);
                    if let Ok(cur_fps) = g.fps
                        && cur_fps.is_finite()
                        && cur_fps > 0.0
                    {
                        let triggered = if fps_drop_alert_pct > 0
                            && active.elapsed_ms >= FPS_WARMUP_MS
                            && active.fps_samples >= 5
                            && active.avg_fps >= FPS_MIN_BASELINE
                            && active.drop_cooldown_ms == 0
                        {
                            let drop = (1.0 - cur_fps / active.avg_fps) * 100.0;
                            if drop >= f64::from(fps_drop_alert_pct) {
                                active.drop_cooldown_ms = FPS_DROP_COOLDOWN_MS;
                                Some(EventKind::FpsDrop {
                                    game: active.name.clone(),
                                    fps: cur_fps,
                                    avg_fps: active.avg_fps,
                                    drop_pct: drop.round() as u32,
                                })
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        // Exponential moving average (slow adaptation so sudden drops stand out).
                        if active.fps_samples == 0 {
                            active.avg_fps = cur_fps;
                        } else {
                            active.avg_fps = active.avg_fps * 0.9 + cur_fps * 0.1;
                        }
                        active.fps_samples = active.fps_samples.saturating_add(1);
                        triggered
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(kind) = drop_event {
                    self.push(clock, EventCat::Game, EventLevel::Warn, kind);
                }
            }
            None => {
                if let Some(prev) = self.active_game.take() {
                    self.push(
                        clock,
                        EventCat::Game,
                        EventLevel::Info,
                        EventKind::GameStopped {
                            name: prev.name,
                            duration_ms: prev.elapsed_ms,
                        },
                    );
                }
            }
        }
    }
}

fn disk_name(d: &Disk) -> String {
    if !d.letters.is_empty() {
        d.letters.join(" ")
    } else if let Ok(model) = &d.model {
        format!("Disk {} ({model})", d.number)
    } else {
        format!("Disk {}", d.number)
    }
}

/// Formats a duration in milliseconds compactly (`12 s`, `3m 15s`, `1h 04m`).
fn fmt_dur(ms: u64) -> String {
    let secs = (ms / 1000).max(1);
    if secs < 60 {
        format!("{secs} s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

/// Renders one event entry as styled spans (in the active interface language).
fn event_spans(e: &EventEntry) -> Vec<Span<'static>> {
    let cat_lbl = tr(e.cat.label());
    let cat_pad = 6usize.saturating_sub(cat_lbl.chars().count()).max(1);
    let msg_style = match e.level {
        EventLevel::Alert => Style::new().fg(th().fail),
        EventLevel::Warn => Style::new().fg(th().warn),
        EventLevel::Info => Style::new().fg(th().text),
    };
    let mut out = vec![
        label_raw(format!("{}  ", e.time)),
        Span::styled(
            format!("{cat_lbl}{:cat_pad$}", ""),
            Style::new().fg(e.cat.color()).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
    ];
    let styled = |s: String| Span::styled(s, msg_style);
    let disk_sep = |d: &str| if d.ends_with(':') { " " } else { ": " };
    match &e.kind {
        EventKind::GpuThrottle {
            gpu_index,
            reasons,
            duration_ms,
            peak_watts,
        } => {
            let joined = reasons
                .iter()
                .map(|r| tr(r).into_owned())
                .collect::<Vec<_>>()
                .join(", ");
            let mut s = format!(
                "GPU {gpu_index}: {joined} {} {} {}",
                tr("throttling"),
                tr("for"),
                fmt_dur(*duration_ms)
            );
            if let Some(w) = peak_watts {
                s.push_str(&format!(" ({} {} W)", tr("max"), num(*w, 0)));
            }
            out.push(styled(s));
        }
        EventKind::CpuTemp {
            sensor,
            peak_c,
            limit_c,
            duration_ms,
        } => {
            out.push(styled(format!(
                "{sensor} {} °C ({} {limit_c} °C), {}",
                num(*peak_c, 1),
                tr("limit"),
                fmt_dur(*duration_ms)
            )));
        }
        EventKind::GpuTemp {
            gpu_index,
            peak_c,
            limit_c,
            duration_ms,
        } => {
            out.push(styled(format!(
                "GPU {gpu_index}: {peak_c} °C ({} {limit_c} °C), {}",
                tr("limit"),
                fmt_dur(*duration_ms)
            )));
        }
        EventKind::GameStarted { name, api, res, fg } => {
            let mut meta = vec![(*api).to_string()];
            if let Some((w, h)) = res {
                meta.push(format!("{w}x{h}"));
            }
            if let Some(fg) = fg {
                meta.push(fg.clone());
            }
            out.push(Span::styled(
                printable(name),
                Style::new().fg(th().game).add_modifier(Modifier::BOLD),
            ));
            out.push(styled(format!(" {} ({})", tr("started"), meta.join(", "))));
        }
        EventKind::GameStopped { name, duration_ms } => {
            out.push(text(printable(name)));
            out.push(label_raw(format!(
                " {} ({})",
                tr("stopped"),
                fmt_dur(*duration_ms)
            )));
        }
        EventKind::FpsDrop {
            game,
            fps,
            avg_fps,
            drop_pct,
        } => {
            out.push(Span::styled(
                printable(game),
                Style::new().fg(th().warn).add_modifier(Modifier::BOLD),
            ));
            out.push(styled(format!(
                ": {} {} FPS ({} {} FPS, -{drop_pct}%)",
                tr("FPS drop to"),
                num(*fps, 0),
                tr("avg"),
                num(*avg_fps, 0)
            )));
        }
        EventKind::DiskSmart { disk } => {
            let p = printable(disk);
            let s = disk_sep(&p);
            out.push(Span::styled(
                p,
                Style::new().fg(th().fail).add_modifier(Modifier::BOLD),
            ));
            out.push(styled(format!("{s}{}", tr("SMART predicts failure"))));
        }
        EventKind::DiskLowSpace {
            disk,
            free_pct,
            free_bytes,
        } => {
            let p = printable(disk);
            let s = disk_sep(&p);
            out.push(Span::styled(
                p,
                Style::new().fg(th().warn).add_modifier(Modifier::BOLD),
            ));
            out.push(styled(format!(
                "{s}{} ({free_pct}%, {} {})",
                tr("free space below 10%"),
                bytes(*free_bytes),
                tr("free")
            )));
        }
    }
    out
}

/// Formats an event as a single plain-text line (`HH:MM:SS  Category  detail`) for clipboard copy.
pub(super) fn format_event_plain(entry: &EventEntry) -> String {
    let mut line = String::new();
    for sp in event_spans(entry) {
        line.push_str(sp.content.as_ref());
    }
    line
}

/// Draws the Events tab (`5 Events`).
pub(super) fn draw_events(frame: &mut Frame<'_>, area: Rect, st: &mut State) {
    let total = st.events.len();
    let filter = st.events_filter;
    let shown_count = st
        .events
        .entries()
        .iter()
        .filter(|e| filter.matches(e.cat))
        .count();
    let right = if filter == EventFilter::All {
        format!("{total} {}", tr("events"))
    } else {
        format!(
            "{shown_count}/{total} {} · {}",
            tr("events"),
            tr(filter.label())
        )
    };
    let block = boxed_subject("events", None, &right);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        st.events_scroll.record(0);
        return;
    }

    // Header bar: category filter pills on the left, active alert thresholds on the right.
    let mut header_spans: Vec<Span<'static>> = vec![Span::raw(" ")];
    for f in EventFilter::ALL {
        let lbl = tr(f.label());
        if f == filter {
            header_spans.push(Span::styled(
                format!("[{lbl}]"),
                Style::new().fg(th().title).add_modifier(Modifier::BOLD),
            ));
        } else {
            header_spans.push(label_raw(format!(" {lbl} ")));
        }
        header_spans.push(Span::raw(" "));
    }
    let fmt_limit = |v: u32, unit: &str| {
        if v == 0 {
            tr("off").into_owned()
        } else {
            format!("{v}{unit}")
        }
    };
    let thresh = format!(
        "CPU ≥ {} · GPU ≥ {} · {} ≥ {}",
        fmt_limit(st.prefs.cpu_temp_alert_c, " °C"),
        fmt_limit(st.prefs.gpu_temp_alert_c, " °C"),
        tr("FPS drop"),
        fmt_limit(st.prefs.fps_drop_alert_pct, "%")
    );
    let head_w: usize = header_spans.iter().map(Span::width).sum();
    if head_w + 3 + thresh.chars().count() <= usize::from(inner.width) {
        header_spans.push(sep());
        header_spans.push(label_raw(thresh));
    }
    put(
        frame,
        Paragraph::new(Line::from(header_spans)),
        Rect::new(inner.x, inner.y, inner.width, 1),
        inner,
    );

    if inner.height <= 2 {
        st.events_scroll.record(0);
        return;
    }
    // Thin divider below header.
    let div = "─".repeat(usize::from(inner.width));
    put(
        frame,
        Paragraph::new(Span::styled(div, Style::new().fg(th().border))),
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
        inner,
    );

    let body = Rect::new(inner.x, inner.y + 2, inner.width, inner.height - 2);
    if shown_count == 0 {
        st.events_scroll.offset = 0;
        st.events_scroll.record(0);
        let msg = if total == 0 {
            tr(
                "No events recorded yet. GPU throttling, temperature alerts, game sessions, FPS drops, SMART warnings, and low disk space appear here.",
            )
        } else {
            tr("No events match this category filter.")
        };
        let lines = wrap(
            vec![Span::styled(
                msg.into_owned(),
                Style::new().fg(th().neutral),
            )],
            body.width.saturating_sub(2),
            1,
            1,
        );
        put(frame, Paragraph::new(lines), body, body);
        return;
    }

    let key = (
        st.events.revision(),
        filter,
        body.width,
        crate::i18n::get(),
        th(),
    );
    if st.events_lines.key != Some(key) {
        let lines = &mut st.events_lines.lines;
        lines.clear();
        for e in st.events.entries().iter().rev() {
            if filter.matches(e.cat) {
                lines.extend(wrap(event_spans(e), body.width, 1, 18));
            }
        }
        st.events_lines.key = Some(key);
    }
    let lines = &st.events_lines.lines;
    let visible = usize::from(body.height);
    let max_offset = lines.len().saturating_sub(visible);
    st.events_scroll.offset = st.events_scroll.offset.min(max_offset);
    let beyond = lines
        .len()
        .saturating_sub(st.events_scroll.offset + visible);
    st.events_scroll.record(beyond);
    let start = st.events_scroll.offset;
    let slice = lines[start..(start + visible).min(lines.len())].to_vec();
    put(frame, Paragraph::new(slice), body, body);
}

/// Wrapped event lines of the last draw, rebuilt only when the log (`EventLog::revision`), the
/// filter, the width, the language or the theme changed.
#[derive(Default)]
pub(in crate::ui) struct LinesCache {
    key: Option<(
        u64,
        EventFilter,
        u16,
        crate::i18n::Lang,
        crate::ui::theme::Theme,
    )>,
    lines: Vec<Line<'static>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DiskTemp, FrameGen, FrameSource, Game, neutral};

    fn thresholds() -> AlertThresholds {
        AlertThresholds {
            cpu_temp_c: 90,
            gpu_temp_c: 85,
        }
    }

    /// Quiet baseline fast sample (no throttling, normal temps, all disks > 50% free).
    fn quiet_fast() -> Fast {
        let mut f = crate::ui::tests::fast(0);
        if let Ok(gpus) = &mut f.gpus {
            gpus[0].throttle = Ok(vec!["idle"]);
            gpus[0].temp = Ok(60);
        }
        if let Ok(cs) = &mut f.cpu_sensors {
            cs.tctl = Ok(60.0);
        }
        if let Ok(disks) = &mut f.disks {
            for d in disks {
                d.free = Ok((500 << 30, 1000 << 30));
            }
        }
        f
    }

    #[test]
    fn gpu_throttle_and_temp_episodes_extend_in_place_with_hysteresis() {
        let mut log = EventLog::default();
        let mut f = quiet_fast();
        log.update_fast("10:00:00", 1000, &f, thresholds());
        assert!(log.is_empty());

        // Trigger GPU power cap throttle + CPU temp 90.5 C + GPU temp 86 C.
        if let Ok(gpus) = &mut f.gpus {
            gpus[0].throttle = Ok(vec!["power cap"]);
            gpus[0].power = Ok((270.0, 300.0));
            gpus[0].temp = Ok(86);
        }
        if let Ok(cs) = &mut f.cpu_sensors {
            cs.tctl = Ok(90.5);
        }
        log.update_fast("10:00:01", 1000, &f, thresholds());
        assert_eq!(log.len(), 3);

        // Next tick: higher peaks extend the same 3 entries in place (no spam).
        if let Ok(gpus) = &mut f.gpus {
            gpus[0].power = Ok((286.0, 300.0));
            gpus[0].temp = Ok(88);
        }
        if let Ok(cs) = &mut f.cpu_sensors {
            cs.tctl = Ok(92.0);
        }
        log.update_fast("10:00:02", 1000, &f, thresholds());
        assert_eq!(log.len(), 3);

        // Still inside 2 C hysteresis band (89.0 > 88.0, 84 > 83): still extends, no new event.
        if let Ok(gpus) = &mut f.gpus {
            gpus[0].throttle = Ok(vec![]);
            gpus[0].temp = Ok(84);
        }
        if let Ok(cs) = &mut f.cpu_sensors {
            cs.tctl = Ok(89.0);
        }
        log.update_fast("10:00:03", 1000, &f, thresholds());
        assert_eq!(log.len(), 3);

        // Verify in-place peak + duration updates.
        assert!(log.entries().iter().any(|e| matches!(
            &e.kind,
            EventKind::GpuThrottle {
                duration_ms: 2000,
                peak_watts: Some(w),
                ..
            } if (*w - 286.0).abs() < 1e-6
        )));
        assert!(log.entries().iter().any(|e| matches!(
            &e.kind,
            EventKind::CpuTemp {
                peak_c,
                duration_ms: 3000,
                ..
            } if (*peak_c - 92.0).abs() < 1e-6
        )));
        assert!(log.entries().iter().any(|e| matches!(
            &e.kind,
            EventKind::GpuTemp {
                peak_c: 88,
                duration_ms: 3000,
                ..
            }
        )));

        // Drop below hysteresis (87.5 <= 88.0) then spike again -> opens a new CPU temp event.
        if let Ok(cs) = &mut f.cpu_sensors {
            cs.tctl = Ok(87.0);
        }
        log.update_fast("10:00:04", 1000, &f, thresholds());
        if let Ok(cs) = &mut f.cpu_sensors {
            cs.tctl = Ok(91.0);
        }
        log.update_fast("10:00:05", 1000, &f, thresholds());
        assert_eq!(log.len(), 4);
    }

    #[test]
    fn apu_power_cap_is_ignored_as_normal_operation() {
        let mut log = EventLog::default();
        let mut f = quiet_fast();
        if let Ok(gpus) = &mut f.gpus {
            gpus[0].power_is_apu = true;
            gpus[0].throttle = Ok(vec!["power cap"]);
            gpus[0].temp = Ok(70);
        }
        log.update_fast("10:00:00", 1000, &f, thresholds());
        assert!(log.is_empty());
    }

    #[test]
    fn game_start_fps_drop_with_cooldown_and_stop() {
        let mut log = EventLog::default();
        let make_fps = |fps_val: f64| Fps {
            rtss: Ok("v2.21".into()),
            pipe: Ok((1, 1)),
            etw: Ok("active"),
            hooked: vec![4242],
            game: Ok(Game {
                pid: 4242,
                name: "Cyberpunk2077.exe".into(),
                api: "D3D12",
                resolution: Ok((2560, 1440)),
                source: FrameSource::Etw,
                fps: Ok(fps_val),
                framegen: Some(FrameGen {
                    real_fps: fps_val / 2.0,
                    multiplier: Some(2),
                    effective: Some(2.0),
                }),
                frametime: Ok((1000.0 / fps_val, 8.0, 12.0)),
                lows: Ok((90.0, 80.0)),
                gpu_time: Ok((7.0, 9.0)),
                cpu_time: None,
                render_latency_ms: None,
                bound: Ok("GPU"),
                peak_ms: Some(10.0),
            }),
        };
        // 6 seconds at steady 120 FPS: emits GameStarted only.
        for s in 0..6 {
            let f = make_fps(120.0);
            log.update_game(&format!("10:00:0{s}"), 1000, Some(&f), 30);
        }
        assert_eq!(log.len(), 1);
        assert!(matches!(
            log.entries()[0].kind,
            EventKind::GameStarted { .. }
        ));

        // Drop to 60 FPS (-50% >= 30%): emits FpsDrop.
        let drop_f = make_fps(60.0);
        log.update_game("10:00:06", 1000, Some(&drop_f), 30);
        assert_eq!(log.len(), 2);
        assert!(matches!(log.entries()[1].kind, EventKind::FpsDrop { .. }));

        // Immediate second tick at 55 FPS is suppressed by 10 s cooldown.
        let drop_f2 = make_fps(55.0);
        log.update_game("10:00:07", 1000, Some(&drop_f2), 30);
        assert_eq!(log.len(), 2);

        // Game exits: emits GameStopped with total session duration.
        let idle = Fps {
            rtss: Ok("v2.21".into()),
            pipe: Ok((1, 0)),
            etw: Ok("active"),
            hooked: vec![],
            game: neutral("no 3D app running"),
        };
        log.update_game("10:00:08", 1000, Some(&idle), 30);
        assert_eq!(log.len(), 3);
        assert!(matches!(
            log.entries()[2].kind,
            EventKind::GameStopped {
                duration_ms: 8000,
                ..
            }
        ));
    }

    #[test]
    fn disk_smart_low_space_and_ring_cap() {
        let mut log = EventLog::default();
        let mut f = quiet_fast();
        if let Ok(disks) = &mut f.disks {
            disks[0].letters = vec!["E:".into()];
            disks[0].free = Ok((50 << 30, 1000 << 30)); // 5% free
        }
        log.update_fast("10:00:00", 1000, &f, thresholds());
        log.update_fast("10:00:01", 1000, &f, thresholds());
        assert_eq!(log.len(), 1);
        assert!(matches!(
            log.entries()[0].kind,
            EventKind::DiskLowSpace { free_pct: 5, .. }
        ));

        let slow = Slow {
            disk_temps: Ok(vec![DiskTemp {
                number: 0,
                model: Some("SSD".into()),
                celsius: Ok(42),
                source: "native",
                health: Ok(true),
                space: None,
            }]),
            gpus: Ok(vec![]),
            procs: None,
            game_ram: None,
            proc_conns: None,
            proc_net: None,
            took: std::time::Duration::ZERO,
        };
        log.update_slow("10:00:02", &slow, f.disks.as_ref().ok().map(Vec::as_slice));
        log.update_slow("10:00:03", &slow, f.disks.as_ref().ok().map(Vec::as_slice));
        assert_eq!(log.len(), 2);
        assert!(matches!(log.entries()[1].kind, EventKind::DiskSmart { .. }));

        // Ring buffer stays capped at MAX_EVENTS.
        for i in 0..(MAX_EVENTS + 25) {
            log.push(
                "10:01:00",
                EventCat::Disk,
                EventLevel::Warn,
                EventKind::DiskSmart {
                    disk: format!("D{i}"),
                },
            );
        }
        assert_eq!(log.len(), MAX_EVENTS);
    }
}
