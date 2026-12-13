//! Primitivos compartilhados pelas tabelas das abas Processos, GPU e Sensores: cursor de
//! seleção, estado genérico de ordenação (`TableState<S>`), colunas responsivas e células.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{State, put};
use crate::fmt::{bytes, num};
use crate::i18n::tr;
use crate::ui::theme::th;
use crate::ui::widgets::gradient;
use crate::win::printable;

// --- Cursor (seleção por posição) ---

/// Seleção de uma lista que muda a cada coleta: mantém a linha parada na posição escolhida
/// (em vez de pular atrás de um PID quando a ordenação muda) e registra o PID exibido nela.
/// As teclas só acumulam o movimento; o desenho aplica sobre a lista atual.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cursor {
    pid: Option<u32>,
    index: usize,
    offset: usize,
    pending: isize,
    /// Linhas visíveis no último desenho (PgUp/PgDn).
    page: usize,
}

impl Cursor {
    pub fn up(&mut self, n: usize) {
        self.pending = self
            .pending
            .saturating_sub(n.try_into().unwrap_or(isize::MAX));
    }

    pub fn down(&mut self, n: usize) {
        self.pending = self
            .pending
            .saturating_add(n.try_into().unwrap_or(isize::MAX));
    }

    pub fn page_up(&mut self) {
        self.up(self.page.max(1));
    }

    pub fn page_down(&mut self) {
        self.down(self.page.max(1));
    }

    pub fn home(&mut self) {
        self.pending = isize::MIN / 2;
    }

    pub fn end(&mut self) {
        self.pending = isize::MAX / 2;
    }

    /// Seleciona a linha `i` (clique do mouse).
    pub fn select(&mut self, i: usize) {
        self.index = i;
        self.pending = 0;
    }

    /// PID selecionado no último desenho.
    #[cfg(test)]
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// O que `resolve` selecionaria, sem mudar nada (para montar o detalhe antes da tabela).
    pub(in crate::ui) fn peek(&self, pids: &[u32]) -> Option<usize> {
        let last = pids.len().checked_sub(1)?;
        let base = self.index.min(last);
        Some(
            (base as isize)
                .saturating_add(self.pending)
                .clamp(0, last as isize) as usize,
        )
    }

    /// Linhas visíveis no último desenho.
    pub(in crate::ui) fn page(&self) -> usize {
        self.page
    }

    /// Aplica o movimento sobre `pids` (na ordem exibida) com `rows` linhas visíveis; devolve
    /// (selecionado, primeira linha visível).
    pub(in crate::ui) fn resolve(&mut self, pids: &[u32], rows: usize) -> (Option<usize>, usize) {
        self.page = rows;
        if pids.is_empty() {
            self.pending = 0;
            self.pid = None;
            return (None, 0);
        }
        let last = pids.len() - 1;
        let base = self.index.min(last);
        let idx = (base as isize)
            .saturating_add(self.pending)
            .clamp(0, last as isize) as usize;
        self.pending = 0;
        self.index = idx;
        self.pid = Some(pids[idx]);
        if idx < self.offset {
            self.offset = idx;
        } else if rows > 0 && idx >= self.offset + rows {
            self.offset = idx + 1 - rows;
        }
        self.offset = self.offset.min(pids.len().saturating_sub(rows.max(1)));
        (Some(idx), self.offset)
    }
}

/// Coluna ordenável de uma tabela (Processos ou GPU).
pub trait SortCol: Copy + Eq + Default + 'static {
    const ALL: &'static [Self];

    fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    fn from_index(i: usize) -> Option<Self> {
        Self::ALL.get(i).copied()
    }

    fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    fn prev(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }

    /// Ordem natural: texto e PID crescentes; números decrescentes (o maior no topo).
    fn natural_desc(self) -> bool;
}

/// Ação uniforme sobre uma tabela interativa (Processos ou GPU).
#[derive(Clone, Copy, Debug)]
pub enum TableInput {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    PrevSort,
    NextSort,
    Invert,
    Scroll { down: bool, lines: usize },
    ClickCol(usize),
    SelectRow(usize),
}

pub(super) trait TableOps {
    fn apply(&mut self, input: TableInput);
}

/// Cursor, coluna de ordenação e direção de uma tabela interativa.
#[derive(Clone, Copy, Debug, Default)]
pub struct TableState<S> {
    pub cursor: Cursor,
    pub sort: S,
    /// Inverte a ordem natural da coluna (tecla `i`).
    pub reverse: bool,
}

impl<S: SortCol> TableState<S> {
    pub fn desc(&self) -> bool {
        self.sort.natural_desc() != self.reverse
    }

    pub fn prev_sort(&mut self) {
        self.sort = self.sort.prev();
    }

    pub fn next_sort(&mut self) {
        self.sort = self.sort.next();
    }

    pub fn invert(&mut self) {
        self.reverse = !self.reverse;
    }

    /// Clique na coluna da ordem inverte; em outra, ordena por ela.
    pub fn click_col(&mut self, col: usize) {
        if let Some(s) = S::from_index(col) {
            if s == self.sort {
                self.reverse = !self.reverse;
            } else {
                self.sort = s;
                self.reverse = false;
            }
        }
    }
}

impl<S: SortCol> TableOps for TableState<S> {
    fn apply(&mut self, input: TableInput) {
        match input {
            TableInput::Up => self.cursor.up(1),
            TableInput::Down => self.cursor.down(1),
            TableInput::PageUp => self.cursor.page_up(),
            TableInput::PageDown => self.cursor.page_down(),
            TableInput::Home => self.cursor.home(),
            TableInput::End => self.cursor.end(),
            TableInput::PrevSort => self.prev_sort(),
            TableInput::NextSort => self.next_sort(),
            TableInput::Invert => self.invert(),
            TableInput::Scroll { down: true, lines } => self.cursor.down(lines),
            TableInput::Scroll { down: false, lines } => self.cursor.up(lines),
            TableInput::ClickCol(c) => self.click_col(c),
            TableInput::SelectRow(r) => self.cursor.select(r),
        }
    }
}

// --- Tabela ---

/// Horizontal alignment of a table column (both header and cell rows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Align {
    Left,
    Center,
    Right,
}

/// Coluna: título, largura, alinhamento, e ordem de saída quando falta largura
/// (0 = nunca sai; maior sai primeiro). A coluna flexível (`flex`) fica com o que sobra.
pub(super) struct Col {
    pub title: &'static str,
    pub w: u16,
    pub align: Align,
    pub drop: u8,
    pub flex: bool,
    /// Takes whatever width is left at the right edge (a long text column such as a path).
    pub fill: bool,
}

pub(super) const fn col(title: &'static str, w: u16, right: bool, drop: u8) -> Col {
    Col {
        title,
        w,
        align: if right { Align::Right } else { Align::Left },
        drop,
        flex: false,
        fill: false,
    }
}

pub(super) const fn col_center(title: &'static str, w: u16, drop: u8) -> Col {
    Col {
        title,
        w,
        align: Align::Center,
        drop,
        flex: false,
        fill: false,
    }
}

pub(super) const fn flex(title: &'static str, min: u16) -> Col {
    Col {
        title,
        w: min,
        align: Align::Left,
        drop: 0,
        flex: true,
        fill: false,
    }
}

/// Left-aligned text column at the end of the table that takes the width left over after the
/// other columns (dropped first, by `drop`, when the table is narrow).
pub(super) const fn fill(title: &'static str, min: u16, drop: u8) -> Col {
    Col {
        title,
        w: min,
        align: Align::Left,
        drop,
        flex: false,
        fill: true,
    }
}

/// Largura máxima da coluna de nomes.
const FLEX_MAX: u16 = 60;
/// Name width cap when a fill column (such as `Path`) takes the spare width instead.
const FLEX_MAX_WITH_FILL: u16 = 32;

/// Larguras das colunas que cabem em `avail` (`None` = coluna fora). Uma coluna de folga
/// entre cada par.
pub(super) fn fit(cols: &[Col], avail: u16) -> Vec<Option<u16>> {
    // Colunas com largura 0 ficam ocultas preservando os índices de ordenação das demais.
    let mut on: Vec<bool> = cols.iter().map(|c| c.w > 0).collect();
    let need = |on: &[bool]| -> u16 {
        let n = on.iter().filter(|x| **x).count() as u16;
        cols.iter()
            .zip(on)
            .filter(|(_, o)| **o)
            .map(|(c, _)| c.w)
            .sum::<u16>()
            + n.saturating_sub(1)
    };
    while need(&on) > avail {
        let worst = cols
            .iter()
            .enumerate()
            .filter(|(i, c)| on[*i] && c.drop > 0)
            .max_by_key(|(_, c)| c.drop)
            .map(|(i, _)| i);
        match worst {
            Some(i) => on[i] = false,
            None => break,
        }
    }
    // A sobra vai para a coluna flexível até `FLEX_MAX`; o resto é dividido entre as outras
    // (em tela larga o número não fica longe do nome).
    let spare = avail.saturating_sub(need(&on));
    // Visible fill columns keep the other columns at their natural width and share all spare
    // width themselves (the name column stops at a shorter cap).
    let fill_count = cols.iter().zip(&on).filter(|(c, o)| c.fill && **o).count() as u16;
    let has_fill = fill_count > 0;
    let flex_cap = if has_fill {
        FLEX_MAX_WITH_FILL
    } else {
        FLEX_MAX
    };
    let flex_extra = cols
        .iter()
        .zip(&on)
        .find(|(c, o)| c.flex && **o)
        .map_or(0, |(c, _)| spare.min(flex_cap.saturating_sub(c.w)));
    let rest = spare - flex_extra;
    // A 1ª coluna (PID) não cresce (encostada na borda); as outras ganham no máximo
    // `EXTRA_MAX` cada (sem vãos largos entre os números); o que sobrar fica à direita.
    const EXTRA_MAX: u16 = 4;
    let others = cols
        .iter()
        .zip(&on)
        .enumerate()
        .filter(|(i, (c, o))| *i > 0 && !c.flex && **o)
        .count() as u16;
    let each = if has_fill {
        0
    } else {
        rest.checked_div(others).unwrap_or(0).min(EXTRA_MAX)
    };
    let fill_each = rest.checked_div(fill_count).unwrap_or(0);
    let mut fill_rem = rest.checked_rem(fill_count).unwrap_or(0);
    cols.iter()
        .zip(&on)
        .enumerate()
        .map(|(i, (c, o))| {
            o.then(|| {
                if c.flex {
                    c.w + flex_extra
                } else if c.fill {
                    let bonus = u16::from(fill_rem > 0);
                    fill_rem = fill_rem.saturating_sub(1);
                    c.w + fill_each + bonus
                } else if i == 0 {
                    c.w
                } else {
                    c.w + each
                }
            })
        })
        .collect()
}

/// Pads `s` (whose display width is `used`) into `w` terminal columns using `align`.
fn pad_aligned(s: &str, used: usize, w: usize, align: Align) -> String {
    let rem = w.saturating_sub(used);
    match align {
        Align::Left => format!("{s}{}", " ".repeat(rem)),
        Align::Right => format!("{}{s}", " ".repeat(rem)),
        Align::Center => {
            let left = rem / 2;
            let right = rem - left;
            format!("{}{s}{}", " ".repeat(left), " ".repeat(right))
        }
    }
}

/// Texto que cabe em `w` colunas do terminal (corta no fim com `…`) e alinhado.
pub(super) fn cell_aligned(s: &str, w: u16, align: Align) -> String {
    let w = usize::from(w);
    let total = Span::raw(s).width();
    // Caminho comum: cabe inteiro, só alinha.
    if total <= w {
        return pad_aligned(s, total, w, align);
    }
    let mut out = String::new();
    let mut used = 0;
    let mut tmp = [0u8; 4];
    for ch in s.chars() {
        let cw = Span::raw(&*ch.encode_utf8(&mut tmp)).width();
        // Reserva 1 coluna para o `…` quando o texto não cabe inteiro.
        let limit = w.saturating_sub(1);
        if used + cw > limit {
            break;
        }
        out.push(ch);
        used += cw;
    }
    if w > 0 {
        out.push('…');
        used += 1;
    }
    pad_aligned(&out, used, w, align)
}

/// Texto que cabe em `w` colunas do terminal (corta no fim com `…`) e alinhado à esquerda/direita.
pub(super) fn cell(s: &str, w: u16, right: bool) -> String {
    cell_aligned(s, w, if right { Align::Right } else { Align::Left })
}

/// Linha da tabela: uma célula por coluna visível, cada uma com o seu estilo.
pub(super) fn row(
    cols: &[Col],
    widths: &[Option<u16>],
    cells: Vec<(String, Style)>,
) -> Line<'static> {
    let mut spans = Vec::new();
    let mut first = true;
    for ((c, w), (s, style)) in cols.iter().zip(widths).zip(cells) {
        let Some(w) = w else { continue };
        if !first {
            spans.push(Span::raw(" "));
        }
        first = false;
        spans.push(Span::styled(cell_aligned(&s, *w, c.align), style));
    }
    Line::from(spans)
}

pub(super) fn header(
    cols: &[Col],
    widths: &[Option<u16>],
    sorted: Option<(usize, bool)>,
) -> Line<'static> {
    let cells = cols
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let mut t = tr(c.title).into_owned();
            let mut style = Style::new().fg(th().label).add_modifier(Modifier::BOLD);
            if let Some((s, desc)) = sorted
                && s == i
            {
                t.push(if desc { '▾' } else { '▴' });
                style = Style::new().fg(th().accent).add_modifier(Modifier::BOLD);
            }
            (t, style)
        })
        .collect();
    row(cols, widths, cells)
}

/// Colunas visíveis na tela: (início, fim exclusivo, índice da coluna), a partir de `x`.
pub(super) fn col_ranges(x: u16, widths: &[Option<u16>]) -> Vec<(u16, u16, usize)> {
    let mut out = Vec::new();
    let mut at = x;
    for (i, w) in widths.iter().enumerate() {
        let Some(w) = w else { continue };
        if !out.is_empty() {
            at += 1;
        }
        out.push((at, at + w, i));
        at += w;
    }
    out
}

pub(super) fn plain(s: String) -> (String, Style) {
    (s, Style::new().fg(th().text))
}

pub(super) fn dim(s: String) -> (String, Style) {
    (s, Style::new().fg(th().label))
}

/// Porcentagem com a cor pela intensidade (cinza no zero) quando `color_usage_pct` está ligado,
/// ou texto padrão quando desligado.
pub(super) fn pct_cell(v: f64) -> (String, Style) {
    if v < 0.05 {
        return dim(num(0.0, 1));
    }
    let style = if super::color_usage_pct() {
        // Texto a partir de 40% do gradiente: a base (índigo escuro no tema padrão) sumiria no
        // fundo e na linha selecionada.
        Style::new().fg(gradient(0.4 + 0.6 * (v / 100.0).clamp(0.0, 1.0)))
    } else {
        Style::new().fg(th().text)
    };
    (num(v, 1), style)
}

pub(super) fn rate(v: f64) -> (String, Style) {
    if v < 1.0 {
        dim("0".into())
    } else {
        plain(format!("{}/s", bytes(v as u64)))
    }
}

/// Mensagem simples (espera, falha) dentro da área.
pub(super) fn note(frame: &mut Frame<'_>, area: Rect, span: Span<'static>) {
    put(frame, Paragraph::new(Line::from(span)), area, area);
}

/// Texto da borda direita quando há filtro aplicado ou em digitação (o texto do usuário não
/// passa por `tr`).
pub(super) fn filter_header(shown: usize, total: usize, filter: &str, filtering: bool) -> String {
    format!(
        "{shown} {} {total} · {} {}{}",
        tr("of"),
        tr("filter:"),
        printable(filter),
        if filtering { "_" } else { "" }
    )
}

/// Filtro por nome (substring case-insensitive) ou PID exato (`filter_lower` já em minúsculas).
pub(super) fn matches_filter(name: &str, pid: u32, filter_lower: &str) -> bool {
    filter_lower.is_empty()
        || name.to_lowercase().contains(filter_lower)
        || pid.to_string() == filter_lower
}

/// Comparação de nomes por ASCII case-insensitive (sem alocar, adequada para executáveis).
pub(super) fn cmp_name_ascii(a: &str, b: &str) -> std::cmp::Ordering {
    a.bytes()
        .map(|c| c.to_ascii_lowercase())
        .cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
}

/// Fundo e negrito da linha selecionada; em modo monocromático usa `REVERSED` para distinguir
/// do negrito usado no processo do jogo.
pub(super) fn selected_row_style() -> Style {
    let mut style = Style::new().bg(th().selected).add_modifier(Modifier::BOLD);
    if th().is_mono() {
        style = style.add_modifier(Modifier::REVERSED);
    }
    style
}

/// Cabeçalho, resolução do cursor, área de acerto do mouse e linhas visíveis de uma tabela.
#[expect(
    clippy::too_many_arguments,
    reason = "parâmetros distintos de desenho da tabela (área, estado, colunas e callbacks de linha)"
)]
pub(super) fn render_table<S: SortCol, T>(
    frame: &mut Frame<'_>,
    area: Rect,
    table: &mut TableState<S>,
    hit: &mut Option<super::ListHit>,
    cols: &[Col],
    rows: &[T],
    pid_of: impl Fn(&T) -> u32,
    cells_of: impl Fn(&T) -> Vec<(String, Style)>,
) {
    if area.height < 2 || area.width < 4 {
        return;
    }
    let widths = fit(cols, area.width);
    let head = Rect::new(area.x, area.y, area.width, 1);
    put(
        frame,
        Paragraph::new(header(
            cols,
            &widths,
            Some((table.sort.index(), table.desc())),
        )),
        head,
        area,
    );
    let body_h = usize::from(area.height - 1);
    let pids: Vec<u32> = rows.iter().map(&pid_of).collect();
    let (sel, offset) = table.cursor.resolve(&pids, body_h);
    *hit = Some(super::ListHit {
        header_y: head.y,
        cols: col_ranges(area.x, &widths),
        body: Rect::new(area.x, area.y + 1, area.width, body_h as u16),
        offset,
        len: rows.len(),
    });
    if rows.is_empty() {
        note(
            frame,
            Rect::new(area.x, area.y + 1, area.width, 1),
            super::label("no process matches the filter"),
        );
        return;
    }
    for (i, item) in rows.iter().enumerate().skip(offset).take(body_h) {
        let mut line = row(cols, &widths, cells_of(item));
        if Some(i) == sel {
            line = line.style(selected_row_style());
        }
        let y = area.y + 1 + (i - offset) as u16;
        put(
            frame,
            Paragraph::new(line),
            Rect::new(area.x, y, area.width, 1),
            area,
        );
    }
}

/// Draws a proportional vertical scrollbar thumb (`┃`) directly on the right border column of a
/// bordered panel (`border_x = box_area.right() - 1`) whenever `total > visible`, costing zero
/// inner table width.
pub(super) fn draw_scrollbar(
    frame: &mut Frame<'_>,
    border_x: u16,
    top_y: u16,
    track_h: u16,
    offset: usize,
    visible: usize,
    total: usize,
) {
    if track_h < 2 || visible == 0 || total <= visible {
        return;
    }
    let th_len = usize::from(track_h);
    let thumb_h = ((visible * th_len) / total).clamp(1, th_len.saturating_sub(1).max(1));
    let max_off = total.saturating_sub(visible);
    let max_pos = th_len.saturating_sub(thumb_h);
    let thumb_pos = (offset.min(max_off) * max_pos + max_off / 2)
        .checked_div(max_off)
        .unwrap_or(0);
    let fg = th().accent;
    let buf = frame.buffer_mut();
    for row in thumb_pos..(thumb_pos + thumb_h) {
        if let Some(cell) = buf.cell_mut((border_x, top_y + row as u16)) {
            cell.set_symbol("┃").set_fg(fg);
        }
    }
}

pub(super) fn game_pid(st: &State) -> Option<u32> {
    st.fps
        .as_ref()
        .and_then(|f| f.game.as_ref().ok())
        .map(|g| g.pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Multiple visible `fill` columns split the spare width instead of each taking all of it.
    #[test]
    fn fit_splits_spare_across_multiple_fill_columns_within_avail() {
        let cols = [
            col("PID", 7, true, 0),
            flex("Name", 16),
            fill("A", 10, 2),
            fill("B", 10, 1),
        ];
        let avail = 100;
        let widths = fit(&cols, avail);
        let visible: Vec<u16> = widths.into_iter().flatten().collect();
        assert_eq!(visible.len(), 4);
        let used = visible.iter().sum::<u16>() + (visible.len() as u16 - 1);
        assert_eq!(used, avail);
        assert_eq!(visible[1], FLEX_MAX_WITH_FILL);
        assert!(visible[2].abs_diff(visible[3]) <= 1);
    }

    #[test]
    fn cell_aligned_centers_and_truncates() {
        assert_eq!(cell_aligned("PID", 7, Align::Center), "  PID  ");
        assert_eq!(cell_aligned("42", 7, Align::Center), "  42   ");
        assert_eq!(cell_aligned("1234567", 7, Align::Center), "1234567");
        assert_eq!(cell_aligned("12345678", 7, Align::Center), "123456…");
    }

    #[test]
    fn scrollbar_places_thumb_at_top_bottom_and_skips_when_all_visible() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let run = |offset: usize, visible: usize, total: usize| -> Vec<String> {
            let mut t = Terminal::new(TestBackend::new(4, 10)).expect("term");
            t.draw(|f| {
                draw_scrollbar(f, 3, 1, 8, offset, visible, total);
            })
            .expect("draw");
            (1..9u16)
                .map(|y| t.backend().buffer()[(3, y)].symbol().to_string())
                .collect()
        };
        // Fits completely: no thumb drawn.
        assert!(run(0, 10, 10).iter().all(|s| s == " "));
        // At top: thumb starts at row 0.
        let top = run(0, 20, 100);
        assert_eq!(top[0], "┃");
        assert_eq!(top[7], " ");
        // Scrolled to bottom: thumb reaches last row.
        let bot = run(80, 20, 100);
        assert_eq!(bot[0], " ");
        assert_eq!(bot[7], "┃");
    }
}
