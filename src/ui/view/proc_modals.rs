//! Balões interativos da aba Processos: afinidade de CPU (grid de threads) e prioridade
//! (processo único ou subárvore completa).

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::{Clear, Paragraph};

use super::state::{AffinityUi, ApplyScope, ModalHit, PriorityUi, default_grid_cols};
use super::{boxed_subject, label, label_raw, line, wrap};
use crate::collect::proc_ctl::Priority;
use crate::i18n::tr;
use crate::ui::theme::th;
use crate::win::printable;

/// Largura fixa de cada célula no grid de threads: `" [x] 00 "` (8 colunas).
const CELL_W: u16 = 8;

fn key_span(k: &str) -> Span<'static> {
    Span::styled(
        tr(k).into_owned(),
        Style::new().fg(th().title).add_modifier(Modifier::BOLD),
    )
}

fn scope_style(active: bool) -> Style {
    if active {
        if th().is_mono() {
            Style::new()
                .fg(th().title)
                .add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            Style::new()
                .fg(th().title)
                .bg(th().selected)
                .add_modifier(Modifier::BOLD)
        }
    } else {
        Style::new().fg(th().label)
    }
}

/// Desenha a linha de escolha de escopo (`This process` vs `Process tree (N)`), retornando as
/// áreas clicáveis para o mouse.
fn draw_scope_row(
    frame: &mut Frame<'_>,
    inner: Rect,
    y: u16,
    scope: ApplyScope,
    tree_len: usize,
) -> (Option<Rect>, Option<Rect>) {
    if y >= inner.bottom() {
        return (None, None);
    }
    let prefix = format!(" {} ", tr("Target:"));
    let single_txt = format!(
        " {} {} ",
        if scope == ApplyScope::Single {
            "●"
        } else {
            "○"
        },
        tr("This process")
    );
    let prefix_w = Span::raw(prefix.as_str()).width() as u16;
    let single_w = Span::raw(single_txt.as_str()).width() as u16;

    let mut spans = vec![
        Span::styled(prefix, Style::new().fg(th().label)),
        Span::styled(single_txt, scope_style(scope == ApplyScope::Single)),
    ];
    let single_rect = Rect::new(inner.x + prefix_w, y, single_w, 1).intersection(inner);

    let tree_rect = if tree_len > 1 {
        let gap = 2u16;
        let tree_txt = format!(
            " {} {} ({tree_len}) ",
            if scope == ApplyScope::Tree {
                "●"
            } else {
                "○"
            },
            tr("Process tree")
        );
        let tree_w = Span::raw(tree_txt.as_str()).width() as u16;
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            tree_txt,
            scope_style(scope == ApplyScope::Tree),
        ));
        spans.push(Span::raw("  "));
        spans.push(label_raw(format!("({})", tr("tab"))));
        let rx = inner.x + prefix_w + single_w + gap;
        Some(Rect::new(rx, y, tree_w, 1).intersection(inner))
    } else {
        spans.push(Span::raw("  "));
        spans.push(label("(no child processes)"));
        None
    };

    line(frame, spans, inner.x, y, inner.width, inner);
    (Some(single_rect), tree_rect)
}

/// Balão de afinidade de CPU com grid interativo das threads disponíveis.
pub(super) fn draw_affinity(
    frame: &mut Frame<'_>,
    area: Rect,
    ui: &mut AffinityUi,
) -> Option<ModalHit> {
    if area.width < 24 || area.height < 8 {
        return None;
    }
    let root = ui.root();
    let subject = format!("{} (PID {})", printable(&root.name), root.pid);
    let max_cols = usize::from(area.width.saturating_sub(6) / CELL_W).clamp(1, 8);
    let cols = default_grid_cols(ui.cpus.len(), max_cols);
    ui.cols = cols;
    let total_grid_rows = ui.cpus.len().div_ceil(cols.max(1));

    // Largura ideal do conteúdo interno: acompanha o grid, o cabeçalho e o escopo sem sobrar demais.
    let grid_w = (cols as u16) * CELL_W + 2;
    let header_w = (tr("CPU affinity").chars().count() + subject.chars().count() + 18) as u16;
    let scope_min_w: u16 = if ui.targets.len() > 1 { 56 } else { 44 };
    let desired_inner_w = grid_w.max(header_w).max(scope_min_w).max(56);
    let max_inner_w = area.width.saturating_sub(2).max(20);
    let inner_w = desired_inner_w.min(max_inner_w);

    // Linhas de dica no rodapé do balão (quebradas se o terminal for estreito).
    let mut hint_spans = vec![
        key_span("↑↓←→"),
        label(" move  "),
        key_span("space"),
        label(" toggle  "),
        key_span("a"),
        label(" all  "),
        key_span("c"),
        label(" clear  "),
        key_span("v"),
        label(" invert  "),
    ];
    if ui.has_smt {
        hint_spans.push(key_span("e"));
        hint_spans.push(label(" even"));
    }
    let mut action_spans = Vec::new();
    if ui.targets.len() > 1 {
        action_spans.push(key_span("tab"));
        action_spans.push(label(" scope    "));
    }
    action_spans.extend([
        key_span("enter"),
        label(" apply    "),
        key_span("esc"),
        label(" cancel"),
    ]);
    let mut footer_lines = wrap(hint_spans, inner_w, 1, 1);
    footer_lines.extend(wrap(action_spans, inner_w, 1, 1));

    let warn_h: u16 = u16::from(ui.warn.is_some());
    // Layout vertical interno:
    // [0] escopo
    // [1] linha em branco
    // [2..2+vis_rows] grid de threads
    // [..] aviso opcional
    // [..] linha em branco
    // [..] rodapé de atalhos
    let fixed_h = 2 + warn_h + 1 + footer_lines.len() as u16;
    let max_inner_h = area.height.saturating_sub(2);
    let avail_grid_h = max_inner_h.saturating_sub(fixed_h).max(1) as usize;
    let vis_rows = total_grid_rows.min(avail_grid_h).max(1);
    let inner_h = (fixed_h + vis_rows as u16).min(max_inner_h);

    let w = (inner_w + 2).min(area.width);
    let h = (inner_h + 2).min(area.height);
    let r = area.centered(Constraint::Length(w), Constraint::Length(h));

    let sel = ui.selected_count();
    let tot = ui.total_count();
    let right = format!("{sel}/{tot} {}", tr("threads"));
    let mut block = boxed_subject("CPU affinity", Some(&subject), &right);
    if sel == 0 {
        block = block.border_style(Style::new().fg(th().warn));
    }

    frame.render_widget(Clear, r);
    let inner = block.inner(r);
    frame.render_widget(block, r);

    let (scope_single, scope_tree) =
        draw_scope_row(frame, inner, inner.y, ui.scope, ui.targets.len());

    // Rolagem vertical automática do grid em terminais muito baixos (mantém o cursor visível).
    let cursor_row = ui.cursor / cols.max(1);
    let scroll_row = if total_grid_rows > vis_rows {
        cursor_row
            .saturating_sub(vis_rows / 2)
            .min(total_grid_rows.saturating_sub(vis_rows))
    } else {
        0
    };

    let grid_x = inner.x + 1;
    let grid_y = inner.y + 2;
    let mut cells = Vec::with_capacity(vis_rows * cols);
    let mono = th().is_mono();

    for vr in 0..vis_rows {
        let row = scroll_row + vr;
        let y = grid_y + vr as u16;
        if y >= inner.bottom() {
            break;
        }
        let mut spans: Vec<Span<'static>> = Vec::with_capacity(cols * 4);
        for c in 0..cols {
            let idx = row * cols + c;
            let Some(&cpu) = ui.cpus.get(idx) else {
                break;
            };
            let checked = ui.is_selected(idx);
            let focused = idx == ui.cursor;
            let cx = grid_x + (c as u16) * CELL_W;
            let cell_rect = Rect::new(cx, y, CELL_W, 1).intersection(inner);
            cells.push((cell_rect, idx));

            let bg_mod = if focused {
                if mono {
                    Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
                } else {
                    Style::new().bg(th().selected).add_modifier(Modifier::BOLD)
                }
            } else {
                Style::new()
            };

            let bracket_style = if focused {
                bg_mod.fg(th().accent)
            } else if checked {
                Style::new().fg(th().label)
            } else {
                Style::new().fg(th().neutral)
            };
            let mark_style = if checked {
                bg_mod.fg(th().ok).add_modifier(Modifier::BOLD)
            } else if focused {
                bg_mod.fg(th().label)
            } else {
                Style::new().fg(th().neutral)
            };
            let num_style = if focused {
                bg_mod.fg(th().title)
            } else if checked {
                Style::new().fg(th().text)
            } else {
                Style::new().fg(th().neutral)
            };

            spans.push(Span::styled(" [", bracket_style));
            spans.push(Span::styled(if checked { "x" } else { " " }, mark_style));
            spans.push(Span::styled("]", bracket_style));
            spans.push(Span::styled(format!(" {cpu:02} "), num_style));
        }
        line(
            frame,
            spans,
            grid_x,
            y,
            inner.width.saturating_sub(1),
            inner,
        );
    }

    let mut cur_y = grid_y + vis_rows as u16;
    if let Some(msg) = ui.warn
        && cur_y < inner.bottom()
    {
        line(
            frame,
            vec![Span::styled(
                format!(" ! {}", tr(msg)),
                Style::new().fg(th().fail).add_modifier(Modifier::BOLD),
            )],
            inner.x,
            cur_y,
            inner.width,
            inner,
        );
        cur_y += 1;
    }

    let footer_y = cur_y + 1;
    if footer_y < inner.bottom() {
        let fh = inner.bottom().saturating_sub(footer_y);
        frame.render_widget(
            Paragraph::new(footer_lines),
            Rect::new(inner.x, footer_y, inner.width, fh),
        );
    }

    Some(ModalHit::Affinity {
        scope_single,
        scope_tree,
        cells,
    })
}

/// Balão de seleção de prioridade do processo (ou da árvore de processos).
pub(super) fn draw_priority(
    frame: &mut Frame<'_>,
    area: Rect,
    ui: &PriorityUi,
) -> Option<ModalHit> {
    if area.width < 28 || area.height < 10 {
        return None;
    }
    let root = ui.root();
    let subject = format!("{} (PID {})", printable(&root.name), root.pid);

    let name_w = Priority::ALL
        .iter()
        .map(|p| tr(p.label()).chars().count())
        .max()
        .unwrap_or(12)
        + 2;
    let cur_tag = format!(" ({})", tr("current"));
    let row_max_w = Priority::ALL
        .iter()
        .map(|p| {
            let extra = if *p == ui.current {
                cur_tag.chars().count()
            } else {
                0
            };
            5 + name_w + tr(p.description()).chars().count() + extra + 2
        })
        .max()
        .unwrap_or(52) as u16;
    let header_w = (tr("process priority").chars().count() + subject.chars().count() + 8) as u16;
    let scope_min_w: u16 = if ui.targets.len() > 1 { 56 } else { 44 };
    let max_inner_w = area.width.saturating_sub(2).max(24);
    let inner_w = row_max_w.max(header_w).max(scope_min_w).min(max_inner_w);

    let footer_lines = if ui.confirm_realtime {
        let mut lines = wrap(
            vec![Span::styled(
                tr("Realtime can freeze the system if CPU hits 100%. Confirm?").into_owned(),
                Style::new().fg(th().high).add_modifier(Modifier::BOLD),
            )],
            inner_w,
            1,
            1,
        );
        lines.extend(wrap(
            vec![
                Span::styled("y", Style::new().fg(th().high).add_modifier(Modifier::BOLD)),
                label(" apply realtime    "),
                key_span("n / esc"),
                label(" cancel"),
            ],
            inner_w,
            1,
            1,
        ));
        lines
    } else {
        let mut hints = vec![key_span("↑↓"), label(" select  ")];
        if ui.targets.len() > 1 {
            hints.push(key_span("tab"));
            hints.push(label(" scope  "));
        }
        hints.push(key_span("enter"));
        hints.push(label(" apply  "));
        hints.push(key_span("esc"));
        hints.push(label(" cancel"));
        wrap(hints, inner_w, 1, 1)
    };

    // Layout vertical: escopo (1) + espaço (1) + 6 prioridades + espaço (1) + rodapé.
    let inner_h = (2 + Priority::ALL.len() as u16 + 1 + footer_lines.len() as u16)
        .min(area.height.saturating_sub(2));
    let w = (inner_w + 2).min(area.width);
    let h = (inner_h + 2).min(area.height);
    let r = area.centered(Constraint::Length(w), Constraint::Length(h));

    let mut block = boxed_subject("process priority", Some(&subject), "");
    if ui.confirm_realtime {
        block = block.border_style(Style::new().fg(th().high));
    }

    frame.render_widget(Clear, r);
    let inner = block.inner(r);
    frame.render_widget(block, r);

    let (scope_single, scope_tree) =
        draw_scope_row(frame, inner, inner.y, ui.scope, ui.targets.len());

    let mono = th().is_mono();
    let list_y = inner.y + 2;
    let mut rows = Vec::with_capacity(Priority::ALL.len());
    for (idx, p) in Priority::ALL.iter().copied().enumerate() {
        let y = list_y + idx as u16;
        if y >= inner.bottom() {
            break;
        }
        let focused = idx == ui.selected;
        let is_cur = p == ui.current;
        let row_rect = Rect::new(inner.x, y, inner.width, 1).intersection(inner);
        rows.push((row_rect, idx));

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
        let dot = if is_cur { "● " } else { "○ " };
        let name = format!("{:<name_w$}", tr(p.label()));
        let desc = tr(p.description()).into_owned();

        let name_style = if p == Priority::Realtime {
            row_bg.fg(th().high).add_modifier(Modifier::BOLD)
        } else if focused {
            row_bg.fg(th().title).add_modifier(Modifier::BOLD)
        } else if is_cur {
            row_bg.fg(th().accent).add_modifier(Modifier::BOLD)
        } else {
            row_bg.fg(th().text)
        };
        let desc_style = if p == Priority::Realtime {
            row_bg.fg(th().warn)
        } else if focused {
            row_bg.fg(th().text)
        } else {
            row_bg.fg(th().label)
        };

        let mut spans = vec![
            Span::styled(marker, row_bg.fg(th().accent).add_modifier(Modifier::BOLD)),
            Span::styled(dot, row_bg.fg(if is_cur { th().ok } else { th().neutral })),
            Span::styled(name, name_style),
            Span::styled(desc, desc_style),
        ];
        if is_cur {
            spans.push(Span::styled(cur_tag.clone(), row_bg.fg(th().accent)));
        }
        // Preenche o resto da linha com o fundo da seleção para a faixa ficar contínua.
        let used: usize = spans.iter().map(Span::width).sum();
        let pad = usize::from(inner.width).saturating_sub(used);
        if pad > 0 {
            spans.push(Span::styled(" ".repeat(pad), row_bg));
        }
        line(frame, spans, inner.x, y, inner.width, inner);
    }

    let footer_y = list_y + Priority::ALL.len() as u16 + 1;
    if footer_y < inner.bottom() {
        let fh = inner.bottom().saturating_sub(footer_y);
        frame.render_widget(
            Paragraph::new(footer_lines),
            Rect::new(inner.x, footer_y, inner.width, fh),
        );
    }

    Some(ModalHit::Priority {
        scope_single,
        scope_tree,
        rows,
    })
}
