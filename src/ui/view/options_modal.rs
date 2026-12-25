//! Interactive Options menu modal (`F2` or `[F2 Options]` in the tab bar).
//!
//! Changes apply immediately and persist through `config::Store` (via `derive_effects`).
//! Layout uses two panes (sections on the left, items on the right) on terminals >= 72 columns
//! wide and falls back to a compact section strip on narrower screens.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::{Clear, Paragraph};

use super::state::{ModalHit, OptionItemHit, State};
use super::{boxed, label, line, wrap};
use crate::config::FoldPool;
use crate::engine::{STEP_MS, clamp_interval};
use crate::i18n::{Lang, tr};
use crate::ui::glyphs::Symbols;
use crate::ui::theme::{self, th};

/// Frametime alert presets (ms), ordered from lowest (120 FPS) to highest (10 FPS).
pub(super) const FRAMETIME_PRESETS: [f64; 8] = [8.3, 11.1, 16.7, 20.0, 25.0, 33.3, 50.0, 100.0];
const CPU_TEMP_PRESETS: [u32; 7] = [0, 75, 80, 85, 90, 95, 100];
const GPU_TEMP_PRESETS: [u32; 7] = [0, 70, 75, 80, 85, 90, 95];
const FPS_DROP_PRESETS: [u32; 5] = [0, 20, 30, 40, 50];

fn step_u32_preset(presets: &[u32], current: u32, dir: i8) -> u32 {
    if dir > 0 {
        presets
            .iter()
            .copied()
            .find(|&p| p > current)
            .unwrap_or(presets[0])
    } else {
        presets
            .iter()
            .rev()
            .copied()
            .find(|&p| p < current)
            .unwrap_or(presets[presets.len() - 1])
    }
}

/// Left-pane section of the Options menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OptionsSection {
    #[default]
    Interface,
    Overview,
    Processes,
    Alerts,
    UpdatesDebug,
}

impl OptionsSection {
    pub const ALL: [Self; 5] = [
        Self::Interface,
        Self::Overview,
        Self::Processes,
        Self::Alerts,
        Self::UpdatesDebug,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Interface => "Interface",
            Self::Overview => "Overview",
            Self::Processes => "Processes",
            Self::Alerts => "Alerts and events",
            Self::UpdatesDebug => "Updates and debug",
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Interface => 0,
            Self::Overview => 1,
            Self::Processes => 2,
            Self::Alerts => 3,
            Self::UpdatesDebug => 4,
        }
    }

    pub const fn from_index(i: usize) -> Self {
        match i {
            0 => Self::Interface,
            1 => Self::Overview,
            2 => Self::Processes,
            3 => Self::Alerts,
            _ => Self::UpdatesDebug,
        }
    }

    pub const fn items(self) -> &'static [OptionItem] {
        match self {
            Self::Interface => &[
                OptionItem::Theme,
                OptionItem::Language,
                OptionItem::GraphSymbols,
                OptionItem::UsagePctColor,
                OptionItem::NetworkUnit,
                OptionItem::Mouse,
                OptionItem::StartMaximized,
            ],
            Self::Overview => &[
                OptionItem::RefreshInterval,
                OptionItem::GraphWindow,
                OptionItem::GameBox,
                OptionItem::StorageSpace,
            ],
            Self::Processes => &[
                OptionItem::ProcessTree,
                OptionItem::UserColumn,
                OptionItem::DiskColumn,
                OptionItem::NetColumns,
                OptionItem::ConnsColumn,
                OptionItem::PathColumn,
            ],
            Self::Alerts => &[
                OptionItem::FrametimeAlert,
                OptionItem::CpuTempAlert,
                OptionItem::GpuTempAlert,
                OptionItem::FpsDropAlert,
            ],
            Self::UpdatesDebug => &[
                OptionItem::CheckUpdates,
                OptionItem::DebugLog,
                OptionItem::OpenConfigFolder,
            ],
        }
    }

    /// Optional read-only note for file-only settings in `config.toml`.
    pub const fn file_note(self) -> Option<&'static str> {
        match self {
            Self::Interface => Some("Custom colors ([colors]): edit config.toml"),
            Self::Processes => Some("Ignored apps ([rtss] ignored): edit config.toml"),
            Self::Overview | Self::Alerts | Self::UpdatesDebug => None,
        }
    }
}

/// Which pane currently receives `↑`/`↓` navigation inside the Options modal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OptionsFocus {
    #[default]
    Items,
    Sections,
}

/// Individual setting or action row inside a section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionItem {
    Theme,
    Language,
    GraphSymbols,
    UsagePctColor,
    NetworkUnit,
    Mouse,
    StartMaximized,
    RefreshInterval,
    GraphWindow,
    GameBox,
    StorageSpace,
    ProcessTree,
    UserColumn,
    DiskColumn,
    NetColumns,
    ConnsColumn,
    PathColumn,
    FrametimeAlert,
    CpuTempAlert,
    GpuTempAlert,
    FpsDropAlert,
    CheckUpdates,
    DebugLog,
    OpenConfigFolder,
}

impl OptionItem {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Theme => "Theme",
            Self::Language => "Language",
            Self::GraphSymbols => "Graph symbols",
            Self::UsagePctColor => "Usage % color",
            Self::NetworkUnit => "Network unit",
            Self::Mouse => "Mouse",
            Self::StartMaximized => "Start maximized",
            Self::RefreshInterval => "Refresh interval",
            Self::GraphWindow => "Graph window",
            Self::GameBox => "Game box",
            Self::StorageSpace => "Storage Space",
            Self::ProcessTree => "Process tree",
            Self::UserColumn => "User column",
            Self::DiskColumn => "Disk column",
            Self::NetColumns => "Network columns",
            Self::ConnsColumn => "Connections column",
            Self::PathColumn => "Path column",
            Self::FrametimeAlert => "Frametime alert",
            Self::CpuTempAlert => "CPU temp alert",
            Self::GpuTempAlert => "GPU temp alert",
            Self::FpsDropAlert => "FPS drop alert",
            Self::CheckUpdates => "Check for updates",
            Self::DebugLog => "Debug log",
            Self::OpenConfigFolder => "Open config folder",
        }
    }

    const fn is_cycle(self) -> bool {
        matches!(
            self,
            Self::Theme
                | Self::Language
                | Self::GraphSymbols
                | Self::NetworkUnit
                | Self::RefreshInterval
                | Self::GraphWindow
                | Self::StorageSpace
                | Self::FrametimeAlert
                | Self::CpuTempAlert
                | Self::GpuTempAlert
                | Self::FpsDropAlert
        )
    }
}

/// Modal state for the Options menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OptionsUi {
    pub section: OptionsSection,
    pub focus: OptionsFocus,
    pub row: usize,
}

impl OptionsUi {
    pub fn current_item(&self) -> Option<OptionItem> {
        self.section.items().get(self.row).copied()
    }

    pub fn select_section(&mut self, section: OptionsSection) {
        if self.section != section {
            self.section = section;
            self.row = 0;
        }
    }

    pub fn move_up(&mut self) {
        match self.focus {
            OptionsFocus::Sections => {
                let idx = self.section.index().saturating_sub(1);
                self.select_section(OptionsSection::from_index(idx));
            }
            OptionsFocus::Items => {
                self.row = self.row.saturating_sub(1);
            }
        }
    }

    pub fn move_down(&mut self) {
        match self.focus {
            OptionsFocus::Sections => {
                let idx = (self.section.index() + 1).min(OptionsSection::ALL.len() - 1);
                self.select_section(OptionsSection::from_index(idx));
            }
            OptionsFocus::Items => {
                let max = self.section.items().len().saturating_sub(1);
                self.row = (self.row + 1).min(max);
            }
        }
    }

    pub fn toggle_focus(&mut self) {
        self.focus = match self.focus {
            OptionsFocus::Sections => OptionsFocus::Items,
            OptionsFocus::Items => OptionsFocus::Sections,
        };
    }
}

/// Steps `frametime_alert_ms` to the next or previous preset (`dir > 0` increases, `dir < 0` decreases).
pub(super) fn step_frametime_alert(current: f64, dir: i8) -> f64 {
    const EPS: f64 = 0.05;
    if dir > 0 {
        FRAMETIME_PRESETS
            .iter()
            .copied()
            .find(|&p| p > current + EPS)
            .unwrap_or(FRAMETIME_PRESETS[FRAMETIME_PRESETS.len() - 1])
    } else {
        FRAMETIME_PRESETS
            .iter()
            .rev()
            .copied()
            .find(|&p| p + EPS < current)
            .unwrap_or(FRAMETIME_PRESETS[0])
    }
}

/// Applies a step (`dir = -1` / `+1`) or toggle/activation (`dir = 0`) to `item`.
/// Returns `true` when the item requests `Effect::OpenConfigFolder`.
pub(super) fn apply_item(st: &mut State, item: OptionItem, dir: i8) -> bool {
    match item {
        OptionItem::Theme => {
            st.prefs.theme = if dir < 0 {
                theme::prev(st.theme_name())
            } else {
                theme::next(st.theme_name())
            }
            .to_string();
            st.forced_mono = false;
        }
        OptionItem::Language => {
            st.prefs.language = match st.prefs.language {
                Lang::EnUs => Lang::PtBr,
                Lang::PtBr => Lang::EnUs,
            };
        }
        OptionItem::GraphSymbols => {
            st.prefs.graph_symbols = match (st.prefs.graph_symbols, dir < 0) {
                (Symbols::Auto, false) | (Symbols::Braille, true) => Symbols::Sixel,
                (Symbols::Sixel, false) | (Symbols::Block, true) => Symbols::Braille,
                (Symbols::Braille, false) | (Symbols::Auto, true) => Symbols::Block,
                (Symbols::Block, false) | (Symbols::Sixel, true) => Symbols::Auto,
            };
        }
        OptionItem::UsagePctColor => {
            st.prefs.color_usage_pct = !st.prefs.color_usage_pct;
        }
        OptionItem::NetworkUnit => {
            st.prefs.net_bytes = !st.prefs.net_bytes;
        }
        OptionItem::Mouse => {
            st.prefs.mouse = !st.prefs.mouse;
        }
        OptionItem::StartMaximized => {
            st.prefs.start_maximized = !st.prefs.start_maximized;
        }
        OptionItem::RefreshInterval => {
            let next = if dir < 0 {
                st.prefs.interval_ms.saturating_sub(STEP_MS)
            } else {
                st.prefs.interval_ms.saturating_add(STEP_MS)
            };
            st.prefs.interval_ms = clamp_interval(next);
        }
        OptionItem::GraphWindow => {
            st.prefs.graph_window = if dir < 0 {
                st.prefs.graph_window.prev()
            } else {
                st.prefs.graph_window.next()
            };
        }
        OptionItem::GameBox => {
            st.toggle_game();
        }
        OptionItem::StorageSpace => {
            st.prefs.fold_pool = match (st.prefs.fold_pool, dir < 0) {
                (FoldPool::Auto, false) | (FoldPool::Expand, true) => FoldPool::Fold,
                (FoldPool::Fold, false) | (FoldPool::Auto, true) => FoldPool::Expand,
                (FoldPool::Expand, false) | (FoldPool::Fold, true) => FoldPool::Auto,
            };
        }
        OptionItem::ProcessTree => {
            st.proc_tree = !st.proc_tree;
        }
        OptionItem::UserColumn => {
            st.prefs.proc_user_col = !st.prefs.proc_user_col;
        }
        OptionItem::DiskColumn => {
            st.prefs.proc_disk_col = !st.prefs.proc_disk_col;
        }
        OptionItem::NetColumns => {
            st.prefs.proc_net_cols = !st.prefs.proc_net_cols;
        }
        OptionItem::ConnsColumn => {
            st.prefs.proc_conns_col = !st.prefs.proc_conns_col;
        }
        OptionItem::PathColumn => {
            st.prefs.proc_path_col = !st.prefs.proc_path_col;
        }
        OptionItem::FrametimeAlert => {
            let step = if dir == 0 { 1 } else { dir };
            st.prefs.frametime_alert_ms = step_frametime_alert(st.prefs.frametime_alert_ms, step);
        }
        OptionItem::CpuTempAlert => {
            let step = if dir == 0 { 1 } else { dir };
            st.prefs.cpu_temp_alert_c =
                step_u32_preset(&CPU_TEMP_PRESETS, st.prefs.cpu_temp_alert_c, step);
        }
        OptionItem::GpuTempAlert => {
            let step = if dir == 0 { 1 } else { dir };
            st.prefs.gpu_temp_alert_c =
                step_u32_preset(&GPU_TEMP_PRESETS, st.prefs.gpu_temp_alert_c, step);
        }
        OptionItem::FpsDropAlert => {
            let step = if dir == 0 { 1 } else { dir };
            st.prefs.fps_drop_alert_pct =
                step_u32_preset(&FPS_DROP_PRESETS, st.prefs.fps_drop_alert_pct, step);
        }
        OptionItem::CheckUpdates => {
            st.prefs.check_updates = !st.prefs.check_updates;
        }
        OptionItem::DebugLog => {
            st.prefs.debug = !st.prefs.debug;
        }
        OptionItem::OpenConfigFolder => {
            return dir == 0;
        }
    }
    false
}

enum ControlValue {
    Cycle { val: String, note: Option<String> },
    Toggle { on: bool, note: Option<String> },
    Action { text: String, note: Option<String> },
}

fn control_value(st: &State, item: OptionItem) -> ControlValue {
    match item {
        OptionItem::Theme => ControlValue::Cycle {
            val: st.theme_name().to_string(),
            note: (st.theme_name() == theme::AUTO).then(|| format!("({})", theme::th().name)),
        },
        OptionItem::Language => ControlValue::Cycle {
            val: match st.prefs.language {
                Lang::EnUs => "English (US)".into(),
                Lang::PtBr => "Português (BR)".into(),
            },
            note: None,
        },
        OptionItem::GraphSymbols => ControlValue::Cycle {
            val: tr(st.prefs.graph_symbols.name()).into_owned(),
            note: (st.prefs.graph_symbols == Symbols::Auto).then(|| "(sixel)".into()),
        },
        OptionItem::UsagePctColor => ControlValue::Toggle {
            on: st.prefs.color_usage_pct,
            note: Some(format!("({})", tr("graph gradient"))),
        },
        OptionItem::NetworkUnit => ControlValue::Cycle {
            val: tr(if st.prefs.net_bytes { "bytes" } else { "bits" }).into_owned(),
            note: None,
        },
        OptionItem::Mouse => ControlValue::Toggle {
            on: st.prefs.mouse,
            note: None,
        },
        OptionItem::StartMaximized => ControlValue::Toggle {
            on: st.prefs.start_maximized,
            note: Some(format!("({})", tr("wintop window"))),
        },
        OptionItem::RefreshInterval => ControlValue::Cycle {
            val: format!("{} ms", st.prefs.interval_ms),
            note: Some(format!("({})", tr("+ / - keys"))),
        },
        OptionItem::GraphWindow => ControlValue::Cycle {
            val: tr(st.prefs.graph_window.label()).into_owned(),
            note: Some(format!("({})", tr("w on Overview"))),
        },
        OptionItem::GameBox => ControlValue::Toggle {
            on: !st.hide_game(),
            note: Some(format!("({})", tr("f on Overview"))),
        },
        OptionItem::StorageSpace => ControlValue::Cycle {
            val: tr(st.prefs.fold_pool.name()).into_owned(),
            note: None,
        },
        OptionItem::ProcessTree => ControlValue::Toggle {
            on: st.proc_tree,
            note: Some(format!("({})", tr("e on Processes"))),
        },
        OptionItem::UserColumn => ControlValue::Toggle {
            on: st.prefs.proc_user_col,
            note: None,
        },
        OptionItem::DiskColumn => ControlValue::Toggle {
            on: st.prefs.proc_disk_col,
            note: Some(format!("({})", tr("real disk, not cache"))),
        },
        OptionItem::NetColumns => ControlValue::Toggle {
            on: st.prefs.proc_net_cols,
            note: Some(format!("({})", tr("received and sent"))),
        },
        OptionItem::ConnsColumn => ControlValue::Toggle {
            on: st.prefs.proc_conns_col,
            note: Some(format!("({})", tr("TCP/UDP sockets"))),
        },
        OptionItem::PathColumn => ControlValue::Toggle {
            on: st.prefs.proc_path_col,
            note: Some(format!("({})", tr("executable location"))),
        },
        OptionItem::FrametimeAlert => {
            let fps = (1000.0 / st.prefs.frametime_alert_ms.max(1.0)).round() as u32;
            ControlValue::Cycle {
                val: format!(
                    "{} ms",
                    crate::i18n::decimal(format!("{:.1}", st.prefs.frametime_alert_ms))
                ),
                note: Some(format!("(~{fps} FPS)")),
            }
        }
        OptionItem::CpuTempAlert => ControlValue::Cycle {
            val: if st.prefs.cpu_temp_alert_c == 0 {
                tr("off").into_owned()
            } else {
                format!("{} °C", st.prefs.cpu_temp_alert_c)
            },
            note: Some(format!("({})", tr("Events tab"))),
        },
        OptionItem::GpuTempAlert => ControlValue::Cycle {
            val: if st.prefs.gpu_temp_alert_c == 0 {
                tr("off").into_owned()
            } else {
                format!("{} °C", st.prefs.gpu_temp_alert_c)
            },
            note: Some(format!("({})", tr("Events tab"))),
        },
        OptionItem::FpsDropAlert => ControlValue::Cycle {
            val: if st.prefs.fps_drop_alert_pct == 0 {
                tr("off").into_owned()
            } else {
                format!("{}%", st.prefs.fps_drop_alert_pct)
            },
            note: Some(format!("({})", tr("below average"))),
        },
        OptionItem::CheckUpdates => ControlValue::Toggle {
            on: st.prefs.check_updates,
            note: Some(format!("({})", tr("on startup"))),
        },
        OptionItem::DebugLog => ControlValue::Toggle {
            on: st.prefs.debug,
            note: Some("(wintop-debug.log)".into()),
        },
        OptionItem::OpenConfigFolder => ControlValue::Action {
            text: format!("[ {} ]", tr("Enter")),
            note: None,
        },
    }
}

fn key_span(k: &str) -> Span<'static> {
    Span::styled(
        tr(k).into_owned(),
        Style::new().fg(th().title).add_modifier(Modifier::BOLD),
    )
}

/// Draws the centered Options menu modal and returns clickable regions for mouse input.
pub(super) fn draw_options(
    frame: &mut Frame<'_>,
    area: Rect,
    st: &State,
    ui: &OptionsUi,
) -> Option<ModalHit> {
    if area.width < 32 || area.height < 9 {
        return None;
    }
    let two_pane = area.width >= 72;
    let w = area.width.saturating_sub(4).clamp(32, 92);
    let items = ui.section.items();
    let note_rows = u16::from(ui.section.file_note().is_some());
    let desired_inner_h = if two_pane {
        let content_rows = OptionsSection::ALL
            .len()
            .max(items.len() + usize::from(note_rows > 0) * 2) as u16;
        content_rows + 3
    } else {
        // Compact single-pane: section strip + blank + items + optional note + blank + footer.
        2 + items.len() as u16 + note_rows * 2 + 2
    };
    let h = (desired_inner_h + 2).min(area.height).max(9);
    let r = area.centered(Constraint::Length(w), Constraint::Length(h));

    frame.render_widget(Clear, r);
    let block = boxed("Options", "");
    let inner = block.inner(r);
    frame.render_widget(block, r);

    if inner.height < 3 || inner.width < 20 {
        return None;
    }

    let mono = th().is_mono();
    let mut section_hits = Vec::with_capacity(OptionsSection::ALL.len());
    let mut item_hits = Vec::with_capacity(items.len());

    let [body_area, footer_area] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);

    let items_area = if two_pane {
        let side_w = OptionsSection::ALL
            .iter()
            .map(|s| Span::raw(tr(s.label()).as_ref()).width() as u16 + 4)
            .max()
            .unwrap_or(20)
            .clamp(20, (body_area.width / 3).clamp(20, 30));
        let [left_area, sep_area, right_area] = Layout::horizontal([
            Constraint::Length(side_w),
            Constraint::Length(1),
            Constraint::Min(16),
        ])
        .areas(body_area);

        // Thin vertical separator between sections and items, straight into the buffer.
        let border = th().border;
        let buf = frame.buffer_mut();
        for y in sep_area.y..sep_area.bottom() {
            if let Some(cell) = buf.cell_mut((sep_area.x, y)) {
                cell.set_symbol("│").set_fg(border);
            }
        }

        // Left pane: section list.
        for (idx, sec) in OptionsSection::ALL.iter().copied().enumerate() {
            let y = left_area.y + idx as u16;
            if y >= left_area.bottom() {
                break;
            }
            let active = sec == ui.section;
            let focused = active && ui.focus == OptionsFocus::Sections;
            let row_rect = Rect::new(left_area.x, y, left_area.width, 1).intersection(left_area);
            section_hits.push((row_rect, sec));

            let row_bg = if focused {
                if mono {
                    Style::new().add_modifier(Modifier::REVERSED)
                } else {
                    Style::new().bg(th().selected)
                }
            } else {
                Style::new()
            };
            let marker = if active { " ▸ " } else { "   " };
            let text_style = if focused {
                row_bg.fg(th().title).add_modifier(Modifier::BOLD)
            } else if active {
                Style::new().fg(th().accent).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(th().label)
            };
            let lbl = tr(sec.label()).into_owned();
            let used = 3 + Span::raw(lbl.as_str()).width();
            let pad = usize::from(left_area.width).saturating_sub(used);
            let mut spans = vec![
                Span::styled(
                    marker,
                    if focused {
                        row_bg.fg(th().accent).add_modifier(Modifier::BOLD)
                    } else {
                        Style::new().fg(th().accent).add_modifier(Modifier::BOLD)
                    },
                ),
                Span::styled(lbl, text_style),
            ];
            if pad > 0 {
                spans.push(Span::styled(" ".repeat(pad), row_bg));
            }
            line(frame, spans, left_area.x, y, left_area.width, left_area);
        }
        right_area
    } else {
        // Narrow single-pane fallback: section selector strip on row 0.
        let [strip, rest] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(body_area);
        let mut spans = vec![Span::raw(" ")];
        let mut x = strip.x + 1;
        for sec in OptionsSection::ALL {
            let active = sec == ui.section;
            let txt = if active {
                format!("[{}]", tr(sec.label()))
            } else {
                tr(sec.label()).into_owned()
            };
            let tw = Span::raw(txt.as_str()).width() as u16;
            if x + tw > strip.right() {
                break;
            }
            section_hits.push((Rect::new(x, strip.y, tw, 1).intersection(strip), sec));
            let st_s = if active {
                Style::new().fg(th().title).add_modifier(Modifier::BOLD)
            } else {
                Style::new().fg(th().label)
            };
            spans.push(Span::styled(txt, st_s));
            spans.push(Span::raw(" "));
            x += tw + 1;
        }
        line(frame, spans, strip.x, strip.y, strip.width, strip);
        Rect::new(
            rest.x,
            rest.y + 1,
            rest.width,
            rest.height.saturating_sub(1),
        )
    };

    // Right pane (or full width when narrow): items in the active section.
    let label_col = items
        .iter()
        .map(|it| Span::raw(tr(it.label()).as_ref()).width())
        .max()
        .unwrap_or(14)
        .max(16)
        + 2;

    for (idx, &item) in items.iter().enumerate() {
        let y = items_area.y + idx as u16;
        if y >= items_area.bottom() {
            break;
        }
        let focused = ui.focus == OptionsFocus::Items && idx == ui.row;
        let row_bg = if focused {
            if mono {
                Style::new().add_modifier(Modifier::REVERSED)
            } else {
                Style::new().bg(th().selected)
            }
        } else {
            Style::new()
        };
        let marker = if focused { " ▸ " } else { "   " };
        let lbl_text = tr(item.label()).into_owned();
        let lbl_w = Span::raw(lbl_text.as_str()).width();
        let lbl_pad = label_col.saturating_sub(lbl_w);

        let lbl_style = if focused {
            row_bg.fg(th().title).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(th().text)
        };
        let mut spans = vec![
            Span::styled(marker, row_bg.fg(th().accent).add_modifier(Modifier::BOLD)),
            Span::styled(lbl_text, lbl_style),
            Span::styled(" ".repeat(lbl_pad), row_bg),
        ];

        let ctrl_x = items_area.x + (3 + label_col) as u16;
        let mut prev_rect = None;
        let mut next_rect = None;

        match control_value(st, item) {
            ControlValue::Cycle { val, note } => {
                let arrow_style = if focused {
                    row_bg.fg(th().accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::new().fg(th().label)
                };
                let val_style = if focused {
                    row_bg.fg(th().title).add_modifier(Modifier::BOLD)
                } else {
                    Style::new().fg(th().accent)
                };
                let val_w = Span::raw(val.as_str()).width() as u16;
                // `◀ ` (2 cells) + value + ` ▶` (2 cells)
                if item.is_cycle() && ctrl_x < items_area.right() {
                    prev_rect = Some(Rect::new(ctrl_x, y, 2, 1).intersection(items_area));
                    let nx = ctrl_x.saturating_add(2).saturating_add(val_w);
                    if nx < items_area.right() {
                        next_rect = Some(Rect::new(nx, y, 2, 1).intersection(items_area));
                    }
                }
                spans.push(Span::styled("◀ ", arrow_style));
                spans.push(Span::styled(val, val_style));
                spans.push(Span::styled(" ▶", arrow_style));
                if let Some(n) = note {
                    spans.push(Span::styled(format!("   {n}"), row_bg.fg(th().label)));
                }
            }
            ControlValue::Toggle { on, note } => {
                let bracket = if focused {
                    row_bg.fg(th().accent)
                } else {
                    Style::new().fg(th().label)
                };
                let mark = if on {
                    row_bg.fg(th().ok).add_modifier(Modifier::BOLD)
                } else if focused {
                    row_bg.fg(th().label)
                } else {
                    Style::new().fg(th().neutral)
                };
                spans.push(Span::styled("[", bracket));
                spans.push(Span::styled(if on { "x" } else { " " }, mark));
                spans.push(Span::styled("]", bracket));
                if let Some(n) = note {
                    spans.push(Span::styled(format!("   {n}"), row_bg.fg(th().label)));
                }
            }
            ControlValue::Action { text, note } => {
                let st_a = if focused {
                    row_bg.fg(th().accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::new().fg(th().title)
                };
                spans.push(Span::styled(text, st_a));
                if let Some(n) = note {
                    spans.push(Span::styled(format!("   {n}"), row_bg.fg(th().label)));
                }
            }
        }

        let used: usize = spans.iter().map(Span::width).sum();
        let tail = usize::from(items_area.width).saturating_sub(used);
        if tail > 0 {
            spans.push(Span::styled(" ".repeat(tail), row_bg));
        }
        line(frame, spans, items_area.x, y, items_area.width, items_area);

        item_hits.push(OptionItemHit {
            row: Rect::new(items_area.x, y, items_area.width, 1).intersection(items_area),
            prev: prev_rect,
            next: next_rect,
            idx,
        });
    }

    // Optional informational note for file-only sections (`[colors]`, `[rtss] ignored`).
    if let Some(note) = ui.section.file_note() {
        let ny = items_area.y + items.len() as u16 + 1;
        if ny < items_area.bottom() {
            let note_lines = wrap(
                vec![label(note)],
                items_area.width.saturating_sub(3).max(1),
                0,
                0,
            );
            if let Some(first) = note_lines.into_iter().next() {
                let mut spans = vec![Span::raw("   ")];
                spans.extend(first.spans);
                line(frame, spans, items_area.x, ny, items_area.width, items_area);
            }
        }
    }

    // Modal footer bar.
    let mut left_hints = vec![
        Span::raw(" "),
        key_span("↑↓"),
        label(" move  "),
        key_span("tab"),
        label(" pane  "),
        key_span("←→"),
        label(" change  "),
        key_span("enter"),
        label(" toggle  "),
        key_span("esc"),
        label(" close"),
    ];
    let saved = label("saved to config.toml ");
    let left_w: usize = left_hints.iter().map(Span::width).sum();
    let saved_w = saved.width();
    if left_w + saved_w + 2 <= usize::from(footer_area.width) {
        let gap = usize::from(footer_area.width) - left_w - saved_w;
        left_hints.push(Span::raw(" ".repeat(gap)));
        left_hints.push(saved);
    }
    frame.render_widget(
        Paragraph::new(ratatui::text::Line::from(left_hints)),
        footer_area,
    );

    Some(ModalHit::Options {
        sections: section_hits,
        items: item_hits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frametime_presets_step_monotonically_and_handle_custom_values() {
        assert_eq!(step_frametime_alert(33.3, 1), 50.0);
        assert_eq!(step_frametime_alert(33.3, -1), 25.0);
        assert_eq!(step_frametime_alert(100.0, 1), 100.0);
        assert_eq!(step_frametime_alert(8.3, -1), 8.3);
        // Custom value from config.toml steps cleanly to adjacent presets.
        assert_eq!(step_frametime_alert(18.5, 1), 20.0);
        assert_eq!(step_frametime_alert(18.5, -1), 16.7);
    }

    #[test]
    fn options_navigation_stays_bounded_and_resets_row_on_section_change() {
        let mut ui = OptionsUi::default();
        assert_eq!(ui.section, OptionsSection::Interface);
        assert_eq!(ui.focus, OptionsFocus::Items);
        ui.move_down();
        ui.move_down();
        assert_eq!(ui.row, 2);
        ui.toggle_focus();
        assert_eq!(ui.focus, OptionsFocus::Sections);
        ui.move_down();
        assert_eq!(ui.section, OptionsSection::Overview);
        assert_eq!(ui.row, 0);
        for _ in 0..10 {
            ui.move_down();
        }
        assert_eq!(ui.section, OptionsSection::UpdatesDebug);
    }
}
