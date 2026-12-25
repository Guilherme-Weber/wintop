//! Aba Geral (v2, a partir do mockup da revisão visual, aprovado pelo usuário): barra de abas,
//! CPU (gráfico total + grade de gráficos por lógico) e GPU (engine mais usada, VRAM por
//! categoria) no topo; memória e rede embaixo à esquerda; discos e jogo (FPS + frametime)
//! embaixo à direita; rodapé com atalhos e o consumo do próprio wintop.
//!
//! Direção do usuário: uso em gráfico; RAM e VRAM em barra; termômetro vertical na CPU e GPU;
//! bordas neutras estilo btop; mínimo/máximo da sessão (tecla `r` zera). Desenho puro a partir
//! do estado (snapshots do `insta`).

use std::cell::Cell;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};

use super::theme::th;
use super::widgets::{Meter, VerticalBar};
use crate::fmt::{bytes, num};
use crate::i18n::tr;
use crate::model::{Cpu, CpuSensors, Disk, Gpu, Memory, Metric, Missing, Nic, OwnUsage};
use crate::win::{printable, printable_cow, sanitize_string};

mod controller;
mod cpu;
mod disks;
mod drawer;
pub(in crate::ui) mod events_tab;
mod game;
mod gpu;
mod gpu_detail;
pub(super) mod gpu_tab;
mod net;
mod options_modal;
mod proc_detail;
mod proc_modals;
pub(super) mod procs_tab;
pub(super) mod sensors_tab;
mod state;
mod table;

pub(super) use controller::Effect;
use cpu::draw_cpu;
use disks::{disk_notes, disk_order, draw_disks};
#[cfg(test)]
pub use drawer::DetailPath;
#[cfg(test)]
pub use drawer::MiniHistory;
#[cfg(test)]
pub use events_tab::EventFilter;
use game::draw_game;
pub(super) use gpu::vram_legend;
use gpu::{
    draw_gpu, draw_unified_vram_bar, engine_label, prepare_gpu, snap_top_height,
    unified_vram_legend, vram_bar,
};
#[cfg(test)]
pub use gpu_detail::GpuDetailUi;
use net::draw_net;
#[cfg(test)]
pub use options_modal::{OptionsFocus, OptionsSection, OptionsUi};
#[cfg(test)]
pub use proc_detail::{DetailCmd, DetailConns, ProcDetailUi};
#[cfg(test)]
pub use procs_tab::ProcCol;
use state::MinMax;
pub use state::{
    AffinityUi, ApplyScope, ListHit, Modal, ModalHit, PriorityUi, RuntimeJob, RuntimeStatus,
    SensorsView, State, Tab, UpdateUi, Zoom,
};
#[cfg(test)]
pub use state::{SensorScroll, TOAST_FOR, Toast};
#[cfg(test)]
pub use table::Column;
#[cfg(test)]
pub use table::TableState;
// --- Texto ---

/// Valor, estado neutro (cinza) ou falha (vermelho, com a causa); sem controles.
fn metric<T>(m: &Metric<T>, f: impl FnOnce(&T) -> String) -> Span<'static> {
    metric_styled(m, th().text, f)
}

/// Como `metric`, mas pinta o valor `Ok` na cor semântica pedida (`accent`, `ok`, `warn`...). O
/// valor `Ok` não passa por `tr`: chamadores que formatam palavras de status ou sufixos
/// traduzíveis aplicam `tr` explicitamente antes de devolver a string.
fn metric_styled<T>(m: &Metric<T>, color: Color, f: impl FnOnce(&T) -> String) -> Span<'static> {
    match m {
        Ok(v) => Span::styled(sanitize_string(f(v)), Style::new().fg(color)),
        Err(Missing::Neutral(s)) => Span::styled(
            printable_cow(&tr(s)).into_owned(),
            Style::new().fg(th().neutral),
        ),
        Err(Missing::Fail(s)) => Span::styled(
            format!("! {}", printable_cow(&tr(s))),
            Style::new().fg(th().fail),
        ),
    }
}

/// Cor semântica para temperatura: normal, elevada (`warn`) perto do limite ou quente (`high`).
fn temp_color(c: f64, limit: f64) -> Color {
    if c >= limit - 10.0 {
        th().high
    } else if c >= limit - 22.0 {
        th().warn
    } else {
        th().text
    }
}

thread_local! {
    /// Active frame setting for coloring usage percentages (`%`) with the graph gradient.
    static COLOR_USAGE_PCT: Cell<bool> = const { Cell::new(true) };
}

pub(super) fn color_usage_pct() -> bool {
    COLOR_USAGE_PCT.with(Cell::get)
}

/// Text style for a usage percentage (`0..=100`): follows the graph gradient when
/// `color_usage_pct` is enabled, or uses plain `th().text` when disabled.
pub(super) fn usage_pct_style(pct: f64, bold: bool) -> Style {
    let fg = if color_usage_pct() {
        usage_color(pct)
    } else {
        th().text
    };
    let s = Style::new().fg(fg);
    if bold {
        s.add_modifier(Modifier::BOLD)
    } else {
        s
    }
}

/// Cor dinâmica pelo percentual de carga (0..=100), a partir de 40% do gradiente do tema para
/// manter leitura nítida sobre fundo escuro (igual às tabelas de Processos/GPU).
fn usage_color(pct: f64) -> Color {
    super::widgets::gradient(0.4 + 0.6 * (pct / 100.0).clamp(0.0, 1.0))
}

/// Estilo semântico dos motivos de throttling da GPU:
/// - sem throttle: `ok` (verde)
/// - térmico / hardware slowdown (`HW thermal`, `SW thermal`, `HW slowdown`, `HW power brake`):
///   `high` + negrito (alerta forte, sem usar `fail` que é reservado a falhas de coleta)
/// - apenas `idle` ou envelope normal de TDP/corrente em APU móvel (`power cap`, `current limit`):
///   `label` discreto (evita falso alarme constante em notebooks)
/// - demais casos (ex.: `power cap` em dGPU): `warn` (amarelo).
pub(super) fn throttle_style(reasons: &[&str], power_is_apu: bool) -> Style {
    if reasons.is_empty() {
        return Style::new().fg(th().ok);
    }
    let severe = reasons.iter().any(|r| {
        matches!(
            *r,
            "HW thermal" | "SW thermal" | "HW slowdown" | "HW power brake"
        )
    });
    if severe {
        return Style::new().fg(th().high).add_modifier(Modifier::BOLD);
    }
    let benign = reasons
        .iter()
        .all(|r| *r == "idle" || (power_is_apu && matches!(*r, "power cap" | "current limit")));
    if benign {
        Style::new().fg(th().label)
    } else {
        Style::new().fg(th().warn)
    }
}

/// Cor semântica para percentual de ocupação em barras (RAM, VRAM, commit, pagefile).
fn bar_pct_color(pct: f64) -> Color {
    if pct >= 95.0 {
        th().high
    } else if pct >= 85.0 {
        th().warn
    } else {
        th().text
    }
}

/// Linha divisória vertical sutil (`┆`) entre sub-painéis e gráficos adjacentes dentro de uma
/// mesma caixa (mais leve que a borda externa sólida `│`, com desenho vetorial no Windows Terminal).
pub(super) fn v_divider(frame: &mut Frame<'_>, x: u16, y: u16, h: u16, bound: Rect) {
    if h == 0 || x < bound.x || x >= bound.right() {
        return;
    }
    let y0 = y.max(bound.y);
    let y1 = y.saturating_add(h).min(bound.bottom());
    let fg = th().border;
    let buf = frame.buffer_mut();
    for row in y0..y1 {
        if let Some(cell) = buf.cell_mut((x, row)) {
            cell.set_symbol("┆").set_fg(fg);
        }
    }
}

/// Largura da faixa do termômetro vertical à direita do gráfico de CPU/GPU (1 col divisor + 5).
const TEMP_BAR_W: u16 = 6;

/// Termômetro vertical: divisor fino à esquerda, limite de referência no topo, barra vertical em
/// braille com o gradiente no meio e a leitura atual embaixo.
fn draw_temp_bar(frame: &mut Frame<'_>, area: Rect, temp_c: f64, limit_c: f64) {
    if area.width < 5 || area.height < 4 {
        return;
    }
    v_divider(frame, area.x, area.y, area.height, area);
    let inner = Rect::new(
        area.x + 1,
        area.y,
        area.width.saturating_sub(1),
        area.height,
    );
    let lim = label(&format!(" {:>3}°", limit_c.round() as i32));
    line(frame, vec![lim], inner.x, inner.y, inner.width, inner);
    let bar_h = inner.height.saturating_sub(2);
    let val = ((temp_c - 20.0) / (limit_c - 20.0).max(1.0)).clamp(0.0, 1.0);
    let bar = Rect::new(
        inner.x + 2,
        inner.y + 1,
        2.min(inner.width.saturating_sub(2)),
        bar_h,
    );
    frame.render_widget(VerticalBar { value: val }, bar.intersection(inner));
    let cur = Span::styled(
        format!(" {:>3}°", temp_c.round() as i32),
        Style::new()
            .fg(temp_color(temp_c, limit_c))
            .add_modifier(Modifier::BOLD),
    );
    line(
        frame,
        vec![cur],
        inner.x,
        inner.y + inner.height - 1,
        inner.width,
        inner,
    );
}

/// Divisor horizontal rotulado (`── memory ────`, `── VRAM ────`) dentro de uma caixa.
fn section_divider(frame: &mut Frame<'_>, divider: Rect, whole: Rect, title: &str) {
    section_divider_right(frame, divider, whole, title, "");
}

/// Divisor horizontal com rótulo à esquerda e contexto opcional à direita (ex.: hardware de RAM).
fn section_divider_right(
    frame: &mut Frame<'_>,
    divider: Rect,
    whole: Rect,
    title: &str,
    right: &str,
) {
    let label_txt = format!("{} ", tr(title));
    let left_w = 3 + Span::raw(label_txt.as_str()).width();
    let total_w = usize::from(divider.width);
    let right_txt = if right.is_empty() {
        String::new()
    } else {
        format!(" {right} ")
    };
    let right_w = Span::raw(right_txt.as_str()).width();
    let mut spans = vec![
        Span::styled("── ", Style::new().fg(th().border)),
        Span::styled(label_txt, Style::new().fg(th().title)),
    ];
    if !right_txt.is_empty() && left_w + right_w + 4 <= total_w {
        let fill = total_w - left_w - right_w - 2;
        spans.push(Span::styled("─".repeat(fill), Style::new().fg(th().border)));
        spans.push(Span::styled(right_txt, Style::new().fg(th().label)));
        spans.push(Span::styled("──", Style::new().fg(th().border)));
    } else {
        let fill = total_w.saturating_sub(left_w);
        spans.push(Span::styled("─".repeat(fill), Style::new().fg(th().border)));
    }
    put(frame, Paragraph::new(Line::from(spans)), divider, whole);
    // Fuse the section divider cleanly into the enclosing box's left/right border walls (`├`/`┤`).
    let border_fg = th().border;
    let buf = frame.buffer_mut();
    if divider.height > 0 && divider.x > 0 {
        let lx = divider.x - 1;
        if let Some(cell) = buf.cell_mut((lx, divider.y))
            && cell.symbol() == "│"
        {
            cell.set_symbol("├").set_fg(border_fg);
        }
        let rx = divider.right();
        if rx < buf.area.right()
            && let Some(cell) = buf.cell_mut((rx, divider.y))
            && cell.symbol() == "│"
        {
            cell.set_symbol("┤").set_fg(border_fg);
        }
    }
}

fn missing(e: &Missing) -> Span<'static> {
    metric::<()>(&Err(e.clone()), |()| String::new())
}

/// Rótulo, já no idioma da interface (`i18n`).
fn label(s: &str) -> Span<'static> {
    Span::styled(tr(s).into_owned(), Style::new().fg(th().label))
}

/// `label` for a static text: borrowed in en-US and on an exact `PT_BR` hit (no allocation).
fn label_static(s: &'static str) -> Span<'static> {
    Span::styled(crate::i18n::tr_static(s), Style::new().fg(th().label))
}

/// Rótulo já traduzido (montado a partir de partes que passaram pelo `tr`) ou só numérico: não
/// passa pelo `tr`.
fn label_raw(s: impl Into<std::borrow::Cow<'static, str>>) -> Span<'static> {
    Span::styled(s, Style::new().fg(th().label))
}

/// Rótulo traduzido numa coluna de `w` caracteres (o texto em pt-BR tem outro tamanho; preenche
/// depois de traduzir, para a coluna seguinte não andar).
fn col_label(s: &str, w: u16) -> Span<'static> {
    label_raw(format!("{:<w$}", tr(s), w = usize::from(w)))
}

/// Largura de uma coluna de rótulos: o maior rótulo já traduzido mais um espaço, nunca menos que
/// `min` (a largura do layout em inglês).
fn col_w(labels: &[&str], min: u16) -> u16 {
    labels
        .iter()
        .map(|l| u16::try_from(tr(l).chars().count()).unwrap_or(u16::MAX) + 1)
        .max()
        .unwrap_or(0)
        .max(min)
}

/// Valor literal já pronto para exibição (nunca traduzido por `tr`: nomes de processo,
/// modelo de hardware, alias de rede, texto digitado). Textos da interface usam `label` ou `tr`
/// explícito.
fn text(s: impl Into<String>) -> Span<'static> {
    Span::styled(s.into(), Style::new().fg(th().text))
}

/// Valor zerado em tom de rótulo (o número fica, só sai do primeiro plano).
fn faded(sp: Span<'static>, zero: bool) -> Span<'static> {
    if zero {
        sp.style(Style::new().fg(th().label))
    } else {
        sp
    }
}

fn sep() -> Span<'static> {
    Span::raw("  ")
}

fn bar_sep() -> Span<'static> {
    Span::styled("  │  ", Style::new().fg(th().border))
}

/// "min X max Y" de um extremo da sessão.
fn minmax(m: MinMax, f: impl Fn(f64) -> String) -> Span<'static> {
    match m.get() {
        Some((lo, hi)) => label(&format!("min {} · max {}", f(lo), f(hi))),
        None => label(""),
    }
}

/// Caixa com borda neutra, título à esquerda e contexto à direita, na própria borda.
fn boxed(title: &str, right: &str) -> Block<'static> {
    boxed_subject(title, None, &tr(right))
}

/// Appends the active fixed graph time window (`1 min`, `5 min`, `15 min`) to a panel's right
/// border label; returns `right` unchanged when `graph_window == GraphWindow::Auto`.
fn with_window_label(st: &State, right: &str) -> String {
    match st.prefs.graph_window {
        crate::config::GraphWindow::Auto => right.to_string(),
        w if right.is_empty() => w.label().to_string(),
        w => format!("{right} · {}", w.label()),
    }
}

/// Como `boxed`, com `subject` literal (não traduzido por `tr`: modelo de hardware, título de
/// jogo) após `" · "` quando presente, e `right` já no idioma da interface.
fn boxed_subject(title: &str, subject: Option<&str>, right: &str) -> Block<'static> {
    let title_style = Style::new().fg(th().title).add_modifier(Modifier::BOLD);
    let mut spans = vec![
        Span::raw(" "),
        Span::styled(printable(&tr(title)), title_style),
    ];
    if let Some(sub) = subject.filter(|s| !s.is_empty()) {
        spans.push(Span::styled(format!(" · {}", printable(sub)), title_style));
    }
    spans.push(Span::raw(" "));
    let mut b = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(th().border))
        .title(Line::from(spans));
    if !right.is_empty() {
        b = b.title(
            Line::from(Span::styled(
                format!(" {right} "),
                Style::new().fg(th().label),
            ))
            .right_aligned(),
        );
    }
    b
}

/// Nome da caixa sem valor: a causa entra no título, com a cor do estado (vermelho na falha).
fn with_failure(b: Block<'static>, e: Option<&Missing>) -> Block<'static> {
    match e {
        Some(e) => b.title(Line::from(vec![missing(e), Span::raw(" ")])),
        None => b,
    }
}

/// Valor curto para um cabeçalho sem espaço para a causa: o valor, "-" (estado neutro) ou
/// "! failed" (a causa inteira vai, quebrada, nas linhas de detalhe da caixa).
fn brief<T>(m: &Metric<T>, f: impl FnOnce(&T) -> String) -> Span<'static> {
    match m {
        Ok(v) => text(f(v)),
        Err(Missing::Neutral(_)) => label("-"),
        Err(Missing::Fail(_)) => failed_span(),
    }
}

/// "! failed", no idioma da interface (mesma largura em pt-BR: "! falhou").
fn failed_span() -> Span<'static> {
    Span::styled(tr("! failed").into_owned(), Style::new().fg(th().fail))
}

/// Desenha um parágrafo recortado a `bound`.
fn put(frame: &mut Frame<'_>, p: Paragraph<'static>, r: Rect, bound: Rect) {
    frame.render_widget(p, r.intersection(bound));
}

fn line(frame: &mut Frame<'_>, spans: Vec<Span<'static>>, x: u16, y: u16, w: u16, bound: Rect) {
    let r = Rect::new(x, y, w, 1).intersection(bound);
    if r.width > 0 && r.height > 0 {
        frame.render_widget(Line::from(spans), r);
    }
}

/// Bytes com unidades completas (B, KB, MB, GB, TB) sem casa decimal acima de 100 (ex.: `477 GB`,
/// `6.7 MB`, `500 KB`), para colunas estreitas da tabela de discos sem abreviar a unidade.
fn compact_bytes(v: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut x = v as f64;
    let mut u = 0;
    while x >= 1024.0 && u < UNITS.len() - 1 {
        x /= 1024.0;
        u += 1;
    }
    if x >= 100.0 || u == 0 {
        format!("{x:.0} {}", UNITS[u])
    } else {
        format!("{} {}", num(x, 1), UNITS[u])
    }
}

fn temp_colored(m: &Metric<f64>, limit: f64) -> Span<'static> {
    let color = m.as_ref().map_or(th().text, |v| temp_color(*v, limit));
    metric_styled(m, color, |v| format!("{} °C", num(*v, 1)))
}

// --- Layout ---

/// Menor terminal em que a aba mostra tudo sem virar ruído (a Geral tem seis caixas; as outras
/// são tabelas); abaixo, o aviso honesto.
pub fn min_size(tab: Tab) -> (u16, u16) {
    match tab {
        Tab::Overview => (80, 24),
        _ => (60, 12),
    }
}

pub fn draw(frame: &mut Frame<'_>, st: &mut State) {
    COLOR_USAGE_PCT.with(|c| c.set(st.prefs.color_usage_pct));
    st.hits.clear();
    let a = frame.area();
    let (min_w, min_h) = min_size(st.tab);
    if a.width < min_w || a.height < min_h {
        let msg = vec![
            Line::from(Span::styled(
                tr("terminal too small").into_owned(),
                Style::new().fg(th().title).add_modifier(Modifier::BOLD),
            )),
            Line::from(vec![
                label(&format!("this tab needs {min_w}x{min_h}")),
                label(&format!("; the terminal is {}x{}", a.width, a.height)),
            ]),
            Line::from(label("resize the window, or press q to quit")),
        ];
        let h = (msg.len() as u16).min(a.height);
        let r = Rect::new(a.x, a.y + a.height.saturating_sub(h) / 2, a.width, h);
        frame.render_widget(Paragraph::new(msg).centered(), r);
        return;
    }
    // Aviso do config (arquivo com erro, gravação recusada): linhas próprias acima do rodapé,
    // inteiras, sem disputar espaço com o estado das fontes.
    let mut notice: Vec<Line<'static>> = st.notice.as_ref().map_or_else(Vec::new, |n| {
        wrap(
            vec![Span::styled(
                format!("! {}", printable_cow(&tr(n))),
                Style::new().fg(th().fail),
            )],
            frame.area().width,
            1,
            3,
        )
    });
    // Resultado de uma ação (a expiração acontece fora do desenho, em `State::expire_toast`).
    if let Some(toast) = &st.toast {
        let (mark, color) = if toast.err {
            ("! ", th().fail)
        } else {
            ("", th().title)
        };
        notice.extend(wrap(
            vec![Span::styled(
                format!("{mark}{}", printable_cow(&tr(&toast.text))),
                Style::new().fg(color),
            )],
            frame.area().width,
            1,
            3,
        ));
    }
    let notice_h = (notice.len() as u16).min(frame.area().height.saturating_sub(10));
    let [tabs, body, notice_area, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(8),
        Constraint::Length(notice_h),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    if notice_h > 0 {
        frame.render_widget(Paragraph::new(notice), notice_area);
    }
    draw_tabs(frame, tabs, st);
    draw_footer(frame, footer, st);
    match st.tab {
        Tab::Overview => draw_overview(frame, body, st),
        Tab::Processes => procs_tab::draw_processes(frame, body, st),
        Tab::Gpu => gpu_tab::draw_gpu_tab(frame, body, st),
        Tab::Sensors => sensors_tab::draw_sensors(frame, body, st),
        Tab::Events => events_tab::draw_events(frame, body, st),
    }
    let modal_hit = if let Modal::Options(ui) = st.modal {
        options_modal::draw_options(frame, body, st, &ui)
    } else {
        match &mut st.modal {
            Modal::None | Modal::Filter | Modal::Options(_) => None,
            Modal::Help { offset, max } => {
                draw_help(frame, body, offset, max);
                None
            }
            Modal::Update(u) => {
                draw_update(frame, body, u);
                None
            }
            Modal::ConfirmEnd { pid, name, .. } => {
                draw_confirm_end(frame, body, *pid, name);
                None
            }
            Modal::Affinity(ui) => proc_modals::draw_affinity(frame, body, ui),
            Modal::Priority(ui) => proc_modals::draw_priority(frame, body, ui),
        }
    };
    st.hits.modal = modal_hit;
}

fn draw_update(frame: &mut Frame<'_>, area: Rect, u: &UpdateUi) {
    let key = |k: &str| {
        Span::styled(
            k.to_string(),
            Style::new().fg(th().title).add_modifier(Modifier::BOLD),
        )
    };
    let ver = |v: &str| {
        Span::styled(
            format!("wintop {v}"),
            Style::new().fg(th().title).add_modifier(Modifier::BOLD),
        )
    };
    let max_inner = area.width.saturating_sub(3).max(1);
    let raw_rows: Vec<Vec<Span<'static>>> = match u {
        UpdateUi::Offer(v) => vec![
            vec![
                ver(v),
                label(" is available (this is "),
                Span::raw(crate::update::current()),
                label("). Update now?"),
            ],
            vec![
                key("y"),
                label(" update and restart    "),
                key("n / esc"),
                label(" not now"),
            ],
        ],
        UpdateUi::Applying(v) => vec![
            vec![label("Downloading "), ver(v), label("...")],
            vec![label("Checking the signature, then wintop restarts.")],
        ],
    };
    let lines: Vec<Line<'static>> = raw_rows
        .into_iter()
        .flat_map(|row| wrap(row, max_inner, 1, 1))
        .collect();
    let w = (lines.iter().map(|l| l.width() as u16).max().unwrap_or(0) + 3).min(area.width);
    let h = (lines.len() as u16 + 2).min(area.height);
    let r = area.centered(Constraint::Length(w), Constraint::Length(h));
    frame.render_widget(ratatui::widgets::Clear, r);
    frame.render_widget(Paragraph::new(lines).block(boxed("update", "")), r);
}

/// Confirmação de encerrar processo (por cima da aba).
fn draw_confirm_end(frame: &mut Frame<'_>, area: Rect, pid: u32, name: &str) {
    let max_inner = area.width.saturating_sub(3).max(1);
    let raw_rows = vec![
        vec![
            label("End "),
            Span::styled(
                format!("{} (PID {pid})", printable(name)),
                Style::new().fg(th().title).add_modifier(Modifier::BOLD),
            ),
            label("? Unsaved work in it is lost."),
        ],
        vec![
            Span::styled("y", Style::new().fg(th().fail).add_modifier(Modifier::BOLD)),
            label(" end process    "),
            Span::styled(
                "n / esc",
                Style::new().fg(th().title).add_modifier(Modifier::BOLD),
            ),
            label(" cancel"),
        ],
    ];
    let lines: Vec<Line<'static>> = raw_rows
        .into_iter()
        .flat_map(|row| wrap(row, max_inner, 1, 1))
        .collect();
    let w = (lines.iter().map(|l| l.width() as u16).max().unwrap_or(0) + 3).min(area.width);
    let h = (lines.len() as u16 + 2).min(area.height);
    let r = area.centered(Constraint::Length(w), Constraint::Length(h));
    frame.render_widget(ratatui::widgets::Clear, r);
    frame.render_widget(Paragraph::new(lines).block(boxed("end process", "")), r);
}

/// Atalhos e siglas da interface (tecla `?`), numa janela por cima da aba.
const HELP: &[(&str, &str)] = &[
    (
        "1-5, tab",
        "switch tabs (Overview, Processes, GPU, Sensors, Events)",
    ),
    (
        "+ / -",
        "update interval (100 ms steps, saved to config.toml)",
    ),
    ("p, space", "pause the screen (collection keeps running)"),
    (
        "z",
        "Overview/Sensors: zoom box or temperature graphs (esc back)",
    ),
    (
        "f",
        "Overview: hide or show the game box (FPS and frametime)",
    ),
    (
        "w",
        "Overview: cycle graph time window (auto, 1, 5, 15 min)",
    ),
    ("r", "reset session min/max and the game history"),
    ("g", "next GPU, with more than one (Overview, GPU)"),
    (
        "f2",
        "open the options menu (theme, language, units, alerts...)",
    ),
    ("↑↓ j k", "select a row (PgUp/PgDn, Home/End)"),
    ("←→  i", "sort column / invert order (Processes, GPU)"),
    ("/  esc", "filter by name or PID / clear the filter"),
    ("enter", "Processes / GPU: docked detail panel"),
    (
        "e, del",
        "Processes tab: process tree / end selected process (confirms)",
    ),
    (
        "a, n, o",
        "Processes tab: CPU affinity / priority / file location",
    ),
    (
        "mouse",
        "click tabs/rows/headers; Shift+drag to select text",
    ),
    ("q", "quit (Ctrl+C also works)"),
    ("", ""),
    (
        "kern",
        "kernel (privileged) share of the CPU time, darker in the graphs",
    ),
    (
        "Tctl, CCD",
        "AMD control/per-chiplet temps (Intel: Package, Core)",
    ),
    ("S  P", "disk with the system / with a page file"),
    ("act, resp", "disk active time / average response time"),
    (
        "FT, lows",
        "frametime; average FPS of the slowest 1% and 0.1% frames",
    ),
    (
        "ETW, pipe",
        "per frame: ETW or RTSS pipe (exact); approx = shared-memory sampling",
    ),
    (
        "real",
        "frames rendered by the game; the rest are generated (frame gen), darker",
    ),
    (
        "red text",
        "a failed source, with its cause; gray = expected state",
    ),
];

fn draw_help(frame: &mut Frame<'_>, area: Rect, offset: &mut usize, max: &mut usize) {
    let keys: Vec<String> = HELP.iter().map(|(k, _)| tr(k).into_owned()).collect();
    let key_w = keys
        .iter()
        .map(|k| Span::raw(k.as_str()).width())
        .max()
        .unwrap_or(0);
    let max_inner = area.width.saturating_sub(3).max(1);
    let prefix_w = key_w + 3;
    let desc_w = usize::from(max_inner).saturating_sub(prefix_w).max(8) as u16;
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(HELP.len());
    for (k, d) in keys.iter().zip(HELP.iter().map(|(_, d)| *d)) {
        if k.is_empty() && d.is_empty() {
            lines.push(Line::raw(""));
            continue;
        }
        let pad = key_w.saturating_sub(Span::raw(k.as_str()).width());
        let key_span = Span::styled(
            format!(" {k}{:pad$}  ", ""),
            Style::new().fg(th().title).add_modifier(Modifier::BOLD),
        );
        let desc = label(d);
        if prefix_w + desc.width() <= usize::from(max_inner) {
            lines.push(Line::from(vec![key_span, desc]));
        } else {
            let wrapped = wrap(vec![desc], desc_w, 0, 0);
            for (idx, wl) in wrapped.into_iter().enumerate() {
                let mut row = Vec::with_capacity(wl.spans.len() + 1);
                if idx == 0 {
                    row.push(key_span.clone());
                } else {
                    row.push(Span::raw(" ".repeat(prefix_w)));
                }
                row.extend(wl.spans);
                lines.push(Line::from(row));
            }
        }
    }
    let w = lines
        .iter()
        .map(|l| l.width() as u16)
        .max()
        .unwrap_or(0)
        .saturating_add(3)
        .min(area.width);
    let h = (lines.len() as u16 + 2).min(area.height);
    let vis_h = usize::from(h.saturating_sub(2));
    let max_off = lines.len().saturating_sub(vis_h);
    *max = max_off;
    *offset = (*offset).min(max_off);
    let right_title = if max_off > 0 {
        "↑↓ scroll · any key closes"
    } else {
        "any key closes"
    };
    let r = area.centered(Constraint::Length(w), Constraint::Length(h));
    frame.render_widget(ratatui::widgets::Clear, r);
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((*offset as u16, 0))
            .block(boxed("help", right_title)),
        r,
    );
}

/// Rows the CPU + memory and GPU + VRAM boxes need to show every detail line (the graphs are
/// what shrinks).
const OVERVIEW_TOP_MIN: u16 = 23;

/// Rows the table keeps under the hardware pane of the Processes and GPU tabs: box borders,
/// header and nine process rows.
const PANE_TABLE_MIN: u16 = 12;

/// Splits a Processes or GPU tab into the Overview box on top (CPU + memory, or GPU + VRAM) and
/// the table below, when the tab has room for the box's full detail and the table minimum;
/// otherwise the whole area stays with the table (`None`). `want` is the preferred pane height,
/// `snap` adjusts it within the allowed range.
fn pane_split(area: Rect, want: u16, snap: impl FnOnce(u16, u16) -> u16) -> (Option<Rect>, Rect) {
    if area.height < OVERVIEW_TOP_MIN + PANE_TABLE_MIN {
        return (None, area);
    }
    let max = area.height - PANE_TABLE_MIN;
    let h = snap(want.clamp(OVERVIEW_TOP_MIN, max), max).clamp(OVERVIEW_TOP_MIN, max);
    let [top, rest] = Layout::vertical([Constraint::Length(h), Constraint::Min(0)]).areas(area);
    (Some(top), rest)
}

/// The CPU + memory box over the Processes table (about 40% of the tab).
pub(super) fn cpu_pane(frame: &mut Frame<'_>, area: Rect, st: &State) -> Rect {
    let (pane, rest) = pane_split(area, area.height * 2 / 5, |h, _| h);
    if let Some(p) = pane {
        draw_cpu(frame, p, st);
    }
    rest
}

/// The GPU + VRAM box over the GPU tab table (about 40% of the tab, snapped like the Overview so
/// the engine graphs split evenly). Returns the table area and whether the box was drawn.
pub(super) fn gpu_pane(frame: &mut Frame<'_>, area: Rect, st: &State) -> (Rect, bool) {
    let prep = prepare_gpu(st, area.width);
    let (pane, rest) = pane_split(area, area.height * 2 / 5, |h, max| {
        snap_top_height(st, prep.as_ref(), h, OVERVIEW_TOP_MIN, max)
    });
    if let Some(p) = pane {
        draw_gpu(frame, p, st, None, prep);
    }
    (rest, pane.is_some())
}

/// A key name in a line of shortcuts.
fn key_span(k: &str) -> Span<'static> {
    Span::styled(
        tr(k).into_owned(),
        Style::new().fg(th().title).add_modifier(Modifier::BOLD),
    )
}

fn draw_overview(frame: &mut Frame<'_>, body: Rect, st: &mut State) {
    // Uma caixa ampliada ocupa a aba inteira.
    if let Some(z) = st.zoom()
        && !(st.hide_game() && z == Zoom::Game)
    {
        match z {
            Zoom::Cpu => {
                draw_cpu(frame, body, st);
            }
            Zoom::Gpu => draw_gpu(frame, body, st, None, None),
            Zoom::Net => draw_net(frame, body, st),
            Zoom::Disks => draw_disks(frame, body, st, &disk_order(st), None),
            Zoom::Game => draw_game(frame, body, st),
        }
        return;
    }
    // Em cima, CPU + memória (como GPU + VRAM ao lado); embaixo, rede compacta à esquerda e
    // discos sobre o jogo à direita (ou discos ocupando toda a direita quando o jogo está oculto).
    // Em cima, pelo menos o que CPU + memória e GPU + VRAM precisam para mostrar todas as
    // linhas de detalhe (o conhost do atalho abre com 30 linhas); os gráficos é que encolhem.
    const TOP_MIN: u16 = OVERVIEW_TOP_MIN;
    let [cpu_col, gpu_col] =
        Layout::horizontal([Constraint::Percentage(56), Constraint::Percentage(44)]).areas(body);
    let [net_col, right_col] =
        Layout::horizontal([Constraint::Percentage(34), Constraint::Percentage(66)]).areas(body);
    // Discos: cabeçalho + uma linha por disco visível, mais uma por causa de falha (inteira,
    // embaixo da tabela). Calculados uma vez e reaproveitados em `draw_disks`.
    let right_inner_w = right_col.width.saturating_sub(2);
    let order = disk_order(st);
    let notes = disk_notes(st, right_inner_w);
    let disk_rows = (order.len() + notes.len()) as u16;
    // Pré-calcula detalhes e engines da GPU uma única vez para `snap_top_height` e `draw_gpu`.
    let gpu_prep = prepare_gpu(st, gpu_col.width);
    // A caixa do jogo tem sempre a mesma altura, com ou sem jogo (o layout não pula quando um
    // jogo abre; pedido do usuário, 2026-11-22). Em terminais muito curtos (piso 80×24, body ≤ 23),
    // cede 2 linhas para que ao menos 1 disco apareça na caixa de discos.
    let game_min = if st.hide_game() {
        0
    } else if body.height <= 23 {
        6
    } else {
        8
    };
    let (want_top, max_top) = if st.hide_game() {
        let bottom_min = (disk_rows.min(3) + 3).max(6).min(body.height / 2);
        let want_bottom = (body.height * 24 / 100)
            .max(disk_rows + 3)
            .max(bottom_min)
            .min(body.height / 2);
        let max_top = body.height.saturating_sub(bottom_min);
        (
            body.height.saturating_sub(want_bottom).min(max_top),
            max_top,
        )
    } else {
        let bottom_min = ((disk_rows.min(3) + 3 + game_min).max(9)).min(body.height / 2);
        let max_top = body.height.saturating_sub(bottom_min);
        ((body.height * 58 / 100).max(TOP_MIN).min(max_top), max_top)
    };
    let gpu_sel = st
        .fast
        .as_ref()
        .and_then(|f| f.gpus.as_ref().ok())
        .map_or(0, |list| st.gpu_index(list.len()));
    let has_slow_vram = gpu_prep
        .as_ref()
        .is_some_and(gpu::PreparedGpu::has_slow_vram);
    let top_key = (
        body.width,
        body.height,
        st.hide_game(),
        disk_rows,
        gpu_sel,
        has_slow_vram,
    );
    let (top_h, latch_top) = match st.overview_top_h {
        Some((k, h)) if k == top_key && h >= TOP_MIN.min(max_top) && h <= max_top => (h, None),
        _ => {
            let h = snap_top_height(
                st,
                gpu_prep.as_ref(),
                want_top,
                TOP_MIN.min(max_top),
                max_top,
            );
            (h, gpu_prep.is_some().then_some((top_key, h)))
        }
    };
    let [top, bottom] =
        Layout::vertical([Constraint::Length(top_h), Constraint::Min(0)]).areas(body);
    let at = |col: Rect, band: Rect| Rect::new(col.x, band.y, col.width, band.height);
    let core_graph = draw_cpu(frame, at(cpu_col, top), st);
    draw_gpu(frame, at(gpu_col, top), st, core_graph, gpu_prep);
    draw_net(frame, at(net_col, bottom), st);
    let right = at(right_col, bottom);
    if st.hide_game() {
        draw_disks(frame, right, st, &order, Some((right_inner_w, notes)));
    } else {
        let disks_h = (disk_rows + 3)
            .min(right.height.saturating_sub(game_min))
            .max(4);
        let [disks, game] =
            Layout::vertical([Constraint::Length(disks_h), Constraint::Min(4)]).areas(right);
        draw_disks(frame, disks, st, &order, Some((right_inner_w, notes)));
        draw_game(frame, game, st);
    }
    drop(order);
    if let Some(entry) = latch_top {
        st.overview_top_h = Some(entry);
    }
}

fn draw_tabs(frame: &mut Frame<'_>, area: Rect, st: &mut State) {
    // Estreito: abas com um espaço só entre elas (sobra para o estado à direita).
    let pad = if area.width < 100 { "" } else { " " };
    let tab = |n: &str, name: &str, t: Tab| -> Span<'static> {
        if st.tab == t {
            Span::styled(
                format!("{pad}[{n} {name}]{pad}"),
                Style::new().fg(th().title).add_modifier(Modifier::BOLD),
            )
        } else {
            // `name` is already translated.
            label_raw(format!(" {pad}{n} {name}{pad} "))
        }
    };
    let spans = vec![
        tab("1", &tr("Overview"), Tab::Overview),
        tab("2", &tr("Processes"), Tab::Processes),
        tab("3", "GPU", Tab::Gpu),
        tab("4", &tr("Sensors"), Tab::Sensors),
        tab("5", &tr("Events"), Tab::Events),
    ];
    let mut x = area.x;
    for (sp, t) in spans.iter().zip(Tab::ALL) {
        let w = sp.width() as u16;
        st.hits.tabs.push((x, x + w, t));
        x += w;
    }
    let tabs = Line::from(spans);
    let tw = (tabs.width() as u16).min(area.width);
    let [left, rest] = Layout::horizontal([Constraint::Length(tw), Constraint::Min(0)]).areas(area);
    frame.render_widget(Paragraph::new(tabs), left);
    let room = usize::from(rest.width.saturating_sub(1));
    let width = |v: &[Span<'static>]| v.iter().map(Span::width).sum::<usize>();
    let key = |k: &str| {
        Span::styled(
            tr(k).into_owned(),
            Style::new().fg(th().title).add_modifier(Modifier::BOLD),
        )
    };
    // O essencial primeiro (ampliação, pausa, intervalo); uptime e relógio só se couberem.
    let mut right = Vec::new();
    if let Some(z) = st.zoom()
        && st.tab == Tab::Overview
    {
        right.push(key(&format!("zoom: {} ", z.name())));
        right.push(label("(z next, esc back)"));
        right.push(bar_sep());
    }
    if st.paused {
        // Destaque sem a cor de falha (vermelho é só para erro); os colchetes valem em
        // monocromático. Forma curta quando estreito.
        let long = "[PAUSED · p resumes]";
        right.push(Span::styled(
            tr(if room >= 40 { long } else { "[PAUSED]" }).into_owned(),
            Style::new()
                .fg(th().frametime)
                .add_modifier(Modifier::BOLD | Modifier::REVERSED),
        ));
        right.push(bar_sep());
    }
    // Intervalo com as teclas que o mudam ao lado (como o btop).
    right.extend([
        key("- "),
        label_raw(format!("{} ms", st.prefs.interval_ms)),
        key(" +"),
    ]);
    // Reserve space for `[F2 Options]` at the right edge of the tab bar so it stays visible and
    // clickable ahead of optional uptime/clock.
    let btn_text = format!("[F2 {}]", tr("Options"));
    let btn_w = Span::raw(btn_text.as_str()).width();
    let sep_w = bar_sep().width();
    let btn_reserve = btn_w + sep_w;
    let room_opt = room.saturating_sub(btn_reserve);
    // Bateria / AC (só em notebooks; em desktops `Ok(None)` não ocupa nada).
    match st.fast.as_ref().map(|f| &f.battery) {
        Some(Ok(Some(b))) => {
            let mut txt = String::from(if b.ac_online { "AC" } else { "BAT" });
            if let Some(p) = b.percent {
                txt.push_str(&format!(" {p}%"));
            }
            if let Some(w) = b.rate_w {
                txt.push_str(&format!(" {w:+.1}W"));
            }
            if let Some(s) = b.remaining_secs {
                let h = s / 3600;
                let m = (s % 3600) / 60;
                if h > 0 {
                    txt.push_str(&format!(" {h}h{m:02}m"));
                } else {
                    txt.push_str(&format!(" {m}m"));
                }
            }
            let color = if b.ac_online {
                if b.charging { th().accent } else { th().ok }
            } else if b.percent.is_some_and(|p| p <= 15) {
                th().high
            } else if b.percent.is_some_and(|p| p <= 30) {
                th().warn
            } else {
                th().text
            };
            let extra = [bar_sep(), Span::styled(txt, Style::new().fg(color))];
            if width(&right) + width(&extra) <= room_opt {
                right.extend(extra);
            }
        }
        Some(Err(e)) => {
            right.push(bar_sep());
            right.push(missing(e));
        }
        _ => {}
    }
    let up = st
        .fast
        .as_ref()
        .and_then(|f| f.cpu.as_ref().ok())
        .map(|c| c.uptime.as_secs());
    if let Some(s) = up {
        let extra = [
            bar_sep(),
            label_raw(format!(
                "up {}d {:02}:{:02}:{:02}",
                s / 86400,
                s / 3600 % 24,
                s / 60 % 60,
                s % 60
            )),
        ];
        if width(&right) + width(&extra) <= room_opt {
            right.extend(extra);
        }
    }
    if !st.clock.is_empty() {
        let extra = [bar_sep(), text(st.clock.clone())];
        if width(&right) + width(&extra) <= room_opt {
            right.extend(extra);
        }
    }
    let btn_active = matches!(st.modal, Modal::Options(_));
    let btn_style = if btn_active {
        Style::new()
            .fg(th().title)
            .add_modifier(Modifier::BOLD | Modifier::REVERSED)
    } else {
        Style::new().fg(th().accent).add_modifier(Modifier::BOLD)
    };
    if width(&right) + btn_reserve <= room {
        right.push(bar_sep());
        right.push(Span::styled(btn_text, btn_style));
        let bx = rest.x + rest.width.saturating_sub(btn_w as u16);
        st.hits.options_btn = Some((bx, bx + btn_w as u16));
    } else if width(&right) + btn_w < usize::from(rest.width) {
        right.push(Span::raw(" "));
        right.push(Span::styled(btn_text, btn_style));
        let bx = rest.x + rest.width.saturating_sub(btn_w as u16);
        st.hits.options_btn = Some((bx, bx + btn_w as u16));
    }
    frame.render_widget(Paragraph::new(Line::from(right)).right_aligned(), rest);
}

fn draw_footer(frame: &mut Frame<'_>, area: Rect, st: &State) {
    let key = |k: &'static str| {
        Span::styled(
            crate::i18n::tr_static(k),
            Style::new().fg(th().title).add_modifier(Modifier::BOLD),
        )
    };
    // Atalhos em grupos inteiros (tecla + rótulo): um grupo que não cabe sai inteiro.
    // Digitando o filtro, as teclas viram texto: só os atalhos do filtro (e Ctrl+C).
    let filtering = st.is_filtering();
    let mut groups: Vec<[Span<'static>; 2]> = Vec::with_capacity(16);
    if !filtering {
        groups.push([key(" 1-5"), label_static(" tabs  ")]);
    }
    // Only the active tab's shortcuts are built (stack arrays, sliced to what applies).
    let overview: [(&'static str, &'static str); 3];
    let sensors: [(&'static str, &'static str); 3];
    let events_bar: [(&'static str, &'static str); 4];
    let pairs: &[(&'static str, &'static str)] = match st.tab {
        Tab::Overview => {
            let fps_lbl = if st.hide_game() {
                " show fps  "
            } else {
                " hide fps  "
            };
            overview = [("r", " reset min/max  "), ("z", " zoom  "), ("f", fps_lbl)];
            &overview
        }
        Tab::Processes | Tab::Gpu if filtering => &[
            (" type", " to filter  "),
            ("enter", " keep  "),
            ("esc", " clear  "),
        ],
        Tab::Processes if st.proc_detail.is_some() => &[
            ("enter/esc", " close detail  "),
            ("o", " location  "),
            ("c", " command  "),
            ("y", " copy  "),
            ("a", " affinity  "),
            ("n", " priority  "),
            ("r", " refresh  "),
        ],
        Tab::Processes if !st.filter.is_empty() => &[
            ("↑↓", " select  "),
            ("←→", " sort  "),
            ("i", " invert  "),
            ("/", " filter  "),
            ("esc", " clear filter  "),
            ("enter", " detail  "),
            ("e", " tree  "),
            ("a", " affinity  "),
            ("n", " priority  "),
            ("o", " location  "),
            ("del", " end process  "),
        ],
        Tab::Processes => &[
            ("↑↓", " select  "),
            ("←→", " sort  "),
            ("i", " invert  "),
            ("/", " filter  "),
            ("enter", " detail  "),
            ("e", " tree  "),
            ("a", " affinity  "),
            ("n", " priority  "),
            ("o", " location  "),
            ("del", " end process  "),
        ],
        Tab::Gpu if st.gpu_detail.is_some() => &[
            ("enter/esc", " close detail  "),
            ("o", " location  "),
            ("y", " copy  "),
            ("r", " runtimes  "),
        ],
        Tab::Gpu if !st.filter.is_empty() => &[
            ("↑↓", " select  "),
            ("←→", " sort  "),
            ("i", " invert  "),
            ("/", " filter  "),
            ("esc", " clear filter  "),
            ("enter", " detail  "),
        ],
        Tab::Gpu => &[
            ("↑↓", " select  "),
            ("←→", " sort  "),
            ("i", " invert  "),
            ("/", " filter  "),
            ("enter", " detail  "),
        ],
        Tab::Sensors => {
            let sensors_zoom = match st.sensors_view {
                SensorsView::Split => " graphs  ",
                SensorsView::GraphsOnly => " table  ",
                SensorsView::TableOnly => " split  ",
            };
            sensors = [
                ("↑↓", " scroll  "),
                ("z", sensors_zoom),
                ("r", " reset min/max  "),
            ];
            let scroll = st.sensors.overflow || st.sensors.offset > 0;
            &sensors[usize::from(!scroll)..]
        }
        Tab::Events => {
            events_bar = [
                ("↑↓", " scroll  "),
                ("←→", " category  "),
                ("y", " copy  "),
                ("c", " clear  "),
            ];
            let scroll = st.events_scroll.overflow || st.events_scroll.offset > 0;
            let end = if st.events.is_empty() { 2 } else { 4 };
            &events_bar[usize::from(!scroll)..end]
        }
    };
    for &(k, l) in pairs {
        groups.push([key(k), label_static(l)]);
    }
    if !filtering && matches!(st.tab, Tab::Overview | Tab::Gpu) && st.gpu_count() > 1 {
        groups.push([key("g"), label_static(" next gpu  ")]);
    }
    if !filtering {
        groups.push([
            key("p"),
            label_static(if st.paused { " resume  " } else { " pause  " }),
        ]);
        groups.push([key("?"), label_static(" help  ")]);
        groups.push([key("q"), label_static(" quit")]);
    }
    // O estado completo à direita, ou o curto quando as teclas não cabem com ele (uma falha
    // aparece sempre inteira).
    let failing = failing_sources(st);
    let status = |narrow: bool| -> Vec<Span<'static>> {
        let mut right = Vec::new();
        let app_label = concat!("wintop v", env!("CARGO_PKG_VERSION"), " ");
        if let Some(f) = &st.fast {
            match &f.own {
                Ok(o) => {
                    right.extend([
                        label_static(app_label),
                        metric(&o.cpu, |v| format!("{}%", num(*v, 2))),
                        Span::raw(" "),
                        metric(&o.private_ws, |v| bytes(*v)),
                    ]);
                    if !narrow || o.commit.is_err() {
                        right.extend([
                            label(" ("),
                            metric(&o.commit, |v| {
                                tr(&format!("{} commit", bytes(*v))).into_owned()
                            }),
                            label(")"),
                        ]);
                    }
                }
                Err(e) => right.extend([label_static(app_label), missing(e)]),
            }
            if !narrow {
                let hist_s = state::HISTORY as u64 * st.prefs.interval_ms / 1000;
                let hist_txt = if hist_s >= 3600 {
                    format!("{}h{}m", hist_s / 3600, (hist_s % 3600) / 60)
                } else if hist_s >= 60 {
                    if hist_s.is_multiple_of(60) {
                        format!("{}m", hist_s / 60)
                    } else {
                        format!("{}m{}s", hist_s / 60, hist_s % 60)
                    }
                } else {
                    format!("{hist_s}s")
                };
                right.extend([
                    bar_sep(),
                    label(&format!("history {hist_txt}")),
                    bar_sep(),
                    label(&format!(
                        "collection {} ms",
                        num(f.took.as_secs_f64() * 1e3, 1)
                    )),
                ]);
            }
        }
        if !right.is_empty() {
            right.push(bar_sep());
        }
        right.push(match failing {
            0 if narrow => Span::styled(tr("all OK ").into_owned(), Style::new().fg(th().ok)),
            0 => Span::styled(
                tr("sources: all OK ").into_owned(),
                Style::new().fg(th().ok),
            ),
            1 => Span::styled(
                tr("! 1 source failing ").into_owned(),
                Style::new()
                    .fg(th().fail)
                    .add_modifier(Modifier::UNDERLINED)
                    .underline_color(th().fail),
            ),
            n => Span::styled(
                tr(&format!("! {n} sources failing ")).into_owned(),
                Style::new()
                    .fg(th().fail)
                    .add_modifier(Modifier::UNDERLINED)
                    .underline_color(th().fail),
            ),
        });
        right
    };
    let keys_w: usize = groups.iter().map(|g| g[0].width() + g[1].width()).sum();
    let full = status(false);
    let full_w: usize = full.iter().map(Span::width).sum();
    let right = if keys_w + full_w + 2 <= usize::from(area.width) {
        full
    } else {
        status(true)
    };
    // O lado direito (estado) tem prioridade; a ajuda usa o que sobra, com 2 colunas de folga.
    let right = Line::from(right);
    let rw = (right.width() as u16).min(area.width);
    let room = usize::from(area.width.saturating_sub(rw).saturating_sub(2));
    // Prioridade na falta de espaço: abas, sair, ajuda, pausa e depois os atalhos da aba;
    // digitando o filtro só há os atalhos dele, na ordem. A ordem na tela continua a natural.
    let n = groups.len();
    let mut priority: Vec<usize> = if filtering || n < 4 {
        (0..n).collect()
    } else {
        // Abas, sair, ajuda, os atalhos da aba e por último a pausa.
        [0, n - 1, n - 2]
            .into_iter()
            .chain(1..n - 3)
            .chain([n - 3])
            .collect()
    };
    priority.dedup();
    let mut keep = vec![false; n];
    let mut used = 0;
    for i in priority {
        let w = groups[i][0].width() + groups[i][1].width();
        if used + w <= room {
            used += w;
            keep[i] = true;
        }
    }
    let left: Vec<Span<'static>> = groups
        .into_iter()
        .zip(keep)
        .filter(|(_, k)| *k)
        .flat_map(|(g, _)| g)
        .collect();
    let left = Line::from(left);
    let [l, r] = Layout::horizontal([Constraint::Min(0), Constraint::Length(rw)]).areas(area);
    frame.render_widget(Paragraph::new(left), l);
    frame.render_widget(Paragraph::new(right).right_aligned(), r);
}

/// Métrica em falha (estado neutro não conta).
fn failed<T>(m: &Metric<T>) -> bool {
    matches!(m, Err(Missing::Fail(_)))
}

/// Fonte em falha: o coletor inteiro, ou qualquer métrica dela (o que aparece em vermelho na
/// tela conta no rodapé). `inner`: as métricas da fonte quando o coletor respondeu.
fn source_failed<T>(m: &Metric<T>, inner: impl FnOnce(&T) -> bool) -> bool {
    match m {
        Ok(v) => inner(v),
        Err(e) => matches!(e, Missing::Fail(_)),
    }
}

/// GPUs que a tela mostra: a selecionada (tecla `g`), ou todas na aba Sensores.
fn shown_gpus<'a, T>(st: &State, l: &'a [T]) -> impl Iterator<Item = &'a T> {
    let (skip, take) = if st.tab == Tab::Sensors {
        (0, l.len())
    } else {
        (st.gpu_index(l.len()), 1)
    };
    l.iter().skip(skip).take(take)
}

/// Fontes com alguma falha.
pub(super) fn failing_sources(st: &State) -> usize {
    let mut n = 0;
    let mut add = |b: bool| n += usize::from(b);
    if let Some(f) = &st.fast {
        add(source_failed(&f.cpu, Cpu::has_failure));
        add(source_failed(&f.cpu_sensors, CpuSensors::has_failure));
        add(source_failed(&f.memory, Memory::has_failure));
        add(source_failed(&f.disks, |l| l.iter().any(Disk::has_failure)));
        add(source_failed(&f.nics, |l| l.iter().any(Nic::has_failure)));
        // Só a GPU exibida (tecla `g`); na aba Sensores, que mostra todas, todas.
        add(source_failed(&f.gpus, |l: &Vec<Gpu>| {
            shown_gpus(st, l).any(Gpu::has_failure)
        }));
        add(matches!(f.battery, Err(Missing::Fail(_))));
        add(source_failed(&f.own, OwnUsage::has_failure));
    }
    let mut slow_gpus_failed = false;
    if let Some(s) = &st.slow {
        slow_gpus_failed = s.gpus.is_err();
        add(source_failed(&s.gpus, |l| {
            match st.fast.as_ref().and_then(|f| f.gpus.as_ref().ok()) {
                Some(fast) => shown_gpus(st, fast).any(|g| {
                    st.slow_of(g)
                        .is_some_and(|sg| sg.has_failure(g.no_nvml.is_some()))
                }),
                None if st.tab == Tab::Sensors => false,
                None => st.slow_gpu(l).is_some_and(|sg| sg.has_failure(false)),
            }
        }));
        // Só dos discos exibidos (um disco removido ou trocado no mesmo número não aparece em
        // aba nenhuma; a lista lenta o tira na coleta seguinte).
        add(source_failed(&s.disk_temps, |_| {
            st.disk_readings()
                .any(|r| r.current && r.temp.has_failure())
        }));
    }
    // Fontes das abas Processos e GPU (só quando visíveis). A lista da GPU herda a falha da
    // coleta lenta da GPU, já contada acima.
    if matches!(st.tab, Tab::Processes | Tab::Gpu) {
        add(matches!(st.procs.as_deref(), Some(Err(Missing::Fail(_)))));
    }
    // Sources of the optional columns, while the table is on screen.
    if st.tab == Tab::Processes
        && matches!(st.procs.as_deref(), Some(Ok(_)))
        && let Some(s) = &st.slow
    {
        let failed_source = |m: &Option<Metric<()>>| matches!(m, Some(Err(Missing::Fail(_))));
        add(st.prefs.proc_conns_col && failed_source(&s.proc_conns));
        add(st.prefs.proc_net_cols && failed_source(&s.proc_net));
    }
    if st.tab == Tab::Gpu {
        match st.gpu_procs.as_deref() {
            Some(Err(Missing::Fail(_))) if !slow_gpus_failed => add(true),
            Some(Ok(list)) => add(list.iter().any(|p| failed(&p.engines))),
            _ => {}
        }
    }
    // Runtimes pedidos na aba GPU (aparecem no detalhe dela).
    add(st.tab == Tab::Gpu
        && st
            .runtimes
            .values()
            .any(|(_, r)| matches!(r, RuntimeStatus::Ready(m) if failed(m))));
    if !st.hide_game()
        && let Some(f) = &st.fps
    {
        n += f.failing_sources();
    }
    n
}

fn waiting(frame: &mut Frame<'_>, area: Rect, block: Block<'static>) {
    frame.render_widget(
        Paragraph::new(Span::styled(
            tr("waiting for the first collection").into_owned(),
            Style::new().fg(th().neutral),
        ))
        .block(block),
        area,
    );
}

/// Caixa sem dados: espera ou a falha do coletor.
fn empty_box<T>(frame: &mut Frame<'_>, area: Rect, title: &str, m: Option<&Metric<T>>) {
    empty_box_block(frame, area, boxed(title, ""), m);
}

/// Como `empty_box`, usando um `Block` já montado (ex.: com `boxed_subject`).
fn empty_box_block<T>(
    frame: &mut Frame<'_>,
    area: Rect,
    block: Block<'static>,
    m: Option<&Metric<T>>,
) {
    match m {
        Some(Err(e)) => frame.render_widget(
            Paragraph::new(missing(e))
                .wrap(ratatui::widgets::Wrap { trim: false })
                .block(block),
            area,
        ),
        _ => waiting(frame, area, block),
    }
}

const SPACES: &str = "                                                                ";

/// `n` spaces, borrowed from a static slice when short (the usual padding).
fn spaces(n: usize) -> Span<'static> {
    match SPACES.get(..n) {
        Some(s) => Span::raw(s),
        None => Span::raw(" ".repeat(n)),
    }
}

/// Quebra `spans` em linhas de até `width` colunas mantendo grupos iniciados por espaço juntos
/// (e quebrando por palavra quando um grupo inteiro não cabe). O separador inicial ("│"/espaço)
/// some e a continuação começa com `indent` espaços. `first` é o recuo da primeira linha.
pub(super) fn wrap(
    spans: Vec<Span<'static>>,
    width: u16,
    first: u16,
    indent: u16,
) -> Vec<Line<'static>> {
    let lead_trim = |s: &str| -> usize {
        s.len() - s.trim_start().trim_start_matches('│').trim_start().len()
    };
    // Fast path: everything fits on the first line. Same result as the loop below: the spans
    // before the first one with text are dropped, that one loses its leading separator, and the
    // rest stay as they are.
    let Some(lead) = spans
        .iter()
        .position(|sp| lead_trim(&sp.content) < sp.content.len())
    else {
        return Vec::new();
    };
    let lead_cut = lead_trim(&spans[lead].content);
    let total = usize::from(first)
        + Span::raw(&spans[lead].content[lead_cut..]).width()
        + spans[lead + 1..].iter().map(Span::width).sum::<usize>();
    if total <= usize::from(width) {
        let mut cur = Vec::with_capacity(spans.len() - lead + 1);
        cur.push(spaces(usize::from(first)));
        let mut rest = spans.into_iter().skip(lead);
        if let Some(sp) = rest.next() {
            cur.push(if lead_cut == 0 {
                sp
            } else {
                Span::styled(sp.content[lead_cut..].to_string(), sp.style)
            });
        }
        cur.extend(rest);
        return vec![Line::from(cur)];
    }
    let starts_group = |sp: &Span<'_>| sp.content.starts_with(char::is_whitespace);
    let mut groups: std::collections::VecDeque<Vec<Span<'static>>> = Default::default();
    for sp in spans {
        if groups.is_empty() || starts_group(&sp) {
            groups.push_back(Vec::new());
        }
        if let Some(g) = groups.back_mut() {
            g.push(sp);
        }
    }
    // Sem o espaço (e o "│") do começo do grupo, para abrir uma linha.
    let trimmed = |g: &[Span<'static>]| -> Vec<Span<'static>> {
        let mut out = Vec::with_capacity(g.len());
        let mut lead = true;
        for sp in g {
            if lead {
                let t = sp.content.trim_start().trim_start_matches('│').trim_start();
                if t.is_empty() {
                    continue;
                }
                lead = false;
                out.push(Span::styled(t.to_string(), sp.style));
            } else {
                out.push(sp.clone());
            }
        }
        out
    };
    // O grupo em palavras (cada palavra vira um grupo); `None` se já é uma palavra só.
    let words = |g: &[Span<'static>]| -> Option<Vec<Vec<Span<'static>>>> {
        let mut out: Vec<Vec<Span<'static>>> = Vec::new();
        // Espaço visto (inclusive no fim de um span): a próxima palavra abre um grupo com ele.
        let mut space = false;
        for sp in g {
            for (i, w) in sp.content.split(' ').enumerate() {
                if i > 0 {
                    space = true;
                }
                if w.is_empty() {
                    continue;
                }
                let new_group = std::mem::take(&mut space);
                let t = if new_group {
                    format!(" {w}")
                } else {
                    w.to_string()
                };
                let part = Span::styled(t, sp.style);
                if out.is_empty() || new_group {
                    out.push(vec![part]);
                } else if let Some(last) = out.last_mut() {
                    last.push(part);
                }
            }
        }
        (out.len() > 1).then_some(out)
    };
    let width = usize::from(width);
    let pad = |n: u16| spaces(usize::from(n));
    let mut lines = Vec::new();
    let mut cur = vec![pad(first)];
    let mut used = usize::from(first);
    let mut empty = true;
    while let Some(g) = groups.pop_front() {
        let g = if empty { trimmed(&g) } else { g };
        if g.is_empty() {
            continue;
        }
        let w: usize = g.iter().map(Span::width).sum();
        if used + w <= width {
            used += w;
            empty = false;
            cur.extend(g);
            continue;
        }
        // Não cabe nem a partir do recuo de uma linha nova: quebra por palavra.
        let start = if lines.is_empty() && empty {
            first
        } else {
            indent
        };
        let tw: usize = trimmed(&g).iter().map(Span::width).sum();
        if usize::from(start) + tw > width
            && let Some(ws) = words(&g)
        {
            for w in ws.into_iter().rev() {
                groups.push_front(w);
            }
            continue;
        }
        if empty {
            // Linha vazia e uma palavra só maior que a largura: entra cortada.
            used += w;
            empty = false;
            cur.extend(g);
            continue;
        }
        lines.push(Line::from(std::mem::take(&mut cur)));
        let g = trimmed(&g);
        used = usize::from(indent) + g.iter().map(Span::width).sum::<usize>();
        cur.push(pad(indent));
        cur.extend(g);
    }
    if !empty {
        lines.push(Line::from(cur));
    }
    lines
}

/// Texto formatado à direita de uma barra (`" 21.0 GB / 32.0 GB (66%)"`) com o percentual
/// colorido por pressão (`warn` ≥ 85%, `high` ≥ 95%).
fn bar_value(m: &Metric<(u64, u64)>) -> (Line<'static>, u16) {
    match m {
        Ok((u, t)) => {
            let p = *u as f64 / (*t).max(1) as f64 * 100.0;
            let main = format!(" {} / {} ", bytes(*u), bytes(*t));
            let pct_txt = format!("({}%)", num(p, 0));
            let pct_fg = if color_usage_pct() {
                bar_pct_color(p)
            } else {
                th().text
            };
            let line = Line::from(vec![
                text(main),
                Span::styled(pct_txt, Style::new().fg(pct_fg)),
            ]);
            let w = line.width() as u16;
            (line, w)
        }
        Err(e) => {
            let sp = missing(e);
            let w = sp.width() as u16;
            (Line::from(sp), w)
        }
    }
}

/// The text right of a bar and its width (`bar_value`), computed once per bar and frame.
type BarValue = (Line<'static>, u16);

/// The value texts of a group of bars (ex.: RAM + commit + pagefile) and their common width, so
/// that all of them end at the same column without moving when a value changes digit count.
fn bar_values<const N: usize>(metrics: [&Metric<(u64, u64)>; N]) -> ([BarValue; N], u16) {
    let values = metrics.map(bar_value);
    let w = values
        .iter()
        .zip(metrics)
        .filter(|(_, m)| m.is_ok())
        .map(|(v, _)| v.1)
        .max()
        .unwrap_or(0);
    (values, w)
}

/// Largura do texto ao lado de uma barra: o valor inteiro antes da barra; quando o valor não
/// cabe junto com uma barra de 4 colunas, cede colunas da barra para nunca cortar `(69%)`.
fn text_room(w: u16, missing: bool, width: u16, label_w: u16) -> u16 {
    let avail = width.saturating_sub(label_w);
    if missing || w + 4 > avail {
        w.min(avail)
    } else {
        w
    }
}

/// Desenha uma linha com rótulo à esquerda, widget de barra customizado e valor alinhado.
#[expect(
    clippy::too_many_arguments,
    reason = "linha de barra parametrizada: área, posição, título, métrica e desenho da barra"
)]
pub(super) fn draw_bar_row(
    frame: &mut Frame<'_>,
    area: Rect,
    row_y: u16,
    name: &str,
    label_w: Option<u16>,
    m: &Metric<(u64, u64)>,
    (val_line, raw_w): BarValue,
    min_text_w: u16,
    draw_bar: impl FnOnce(&mut Frame<'_>, Rect),
) {
    if row_y >= area.height {
        return;
    }
    let y = area.y + row_y;
    let label_span = label(name);
    let lw = label_w
        .unwrap_or_else(|| label_span.width() as u16 + 1)
        .min(area.width);
    let target_w = if m.is_err() {
        raw_w
    } else {
        raw_w.max(min_text_w)
    };
    let text_w = text_room(target_w, m.is_err(), area.width, lw);
    line(frame, vec![label_span], area.x, y, lw, area);
    let bar_w = area.width.saturating_sub(lw + text_w);
    let bar = Rect::new(area.x + lw, y, bar_w, 1).intersection(area);
    draw_bar(frame, bar);
    let p = if m.is_err() {
        Paragraph::new(val_line)
    } else {
        Paragraph::new(val_line).right_aligned()
    };
    put(frame, p, Rect::new(area.x + lw + bar_w, y, text_w, 1), area);
}

/// Linha "rótulo ⣿⣿ usado/total" dentro de `area`, na linha `row`, com largura mínima de texto
/// opcional (`min_text_w`) para alinhar várias barras do mesmo bloco.
#[expect(
    clippy::too_many_arguments,
    reason = "bar row: area, position, title, metric, its value text and the common width"
)]
fn bar_line(
    frame: &mut Frame<'_>,
    area: Rect,
    row: u16,
    name: &str,
    label_w: Option<u16>,
    m: &Metric<(u64, u64)>,
    value: BarValue,
    min_text_w: u16,
) {
    draw_bar_row(
        frame,
        area,
        row,
        name,
        label_w,
        m,
        value,
        min_text_w,
        |frame, bar| {
            if let Ok((u, t)) = m {
                let v = if *t > 0 { *u as f64 / *t as f64 } else { 0.0 };
                frame.render_widget(Meter { value: v }, bar);
            }
        },
    );
}
