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
    pub(in crate::ui) fn peek(&self, len: usize) -> Option<usize> {
        let last = len.checked_sub(1)?;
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

    /// Aplica o movimento sobre `len` linhas (na ordem exibida; `pid_at` dá o PID de uma delas)
    /// com `rows` linhas visíveis; devolve (selecionado, primeira linha visível).
    pub(in crate::ui) fn resolve(
        &mut self,
        len: usize,
        pid_at: impl FnOnce(usize) -> u32,
        rows: usize,
    ) -> (Option<usize>, usize) {
        self.page = rows;
        if len == 0 {
            self.pending = 0;
            self.pid = None;
            return (None, 0);
        }
        let last = len - 1;
        let base = self.index.min(last);
        let idx = (base as isize)
            .saturating_add(self.pending)
            .clamp(0, last as isize) as usize;
        self.pending = 0;
        self.index = idx;
        self.pid = Some(pid_at(idx));
        if idx < self.offset {
            self.offset = idx;
        } else if rows > 0 && idx >= self.offset + rows {
            self.offset = idx + 1 - rows;
        }
        self.offset = self.offset.min(len.saturating_sub(rows.max(1)));
        (Some(idx), self.offset)
    }
}

/// A column of an interactive table (Processes or GPU). The enum is the only place that knows the
/// columns: title and width, visibility, order and cell all match on it, so a column cannot be
/// drawn, sorted or hidden as if it were another one.
pub trait Column: Copy + Eq + Default + 'static {
    /// Every column, in table order.
    const ALL: &'static [Self];

    fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    fn from_index(i: usize) -> Option<Self> {
        Self::ALL.get(i).copied()
    }

    /// Whether the table can be sorted by it.
    fn sorts(self) -> bool {
        true
    }

    /// Ordem natural: texto e PID crescentes; números decrescentes (o maior no topo).
    fn natural_desc(self) -> bool;

    /// The order used when the table was sorted by this column and it was hidden.
    fn when_hidden(self) -> Self {
        Self::default()
    }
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

/// Cursor, coluna de ordenação e direção de uma tabela interativa. The table is never sorted by a
/// hidden column (`show_only`).
#[derive(Clone, Copy, Debug, Default)]
pub struct TableState<S> {
    pub cursor: Cursor,
    pub sort: S,
    /// Inverte a ordem natural da coluna (tecla `i`).
    pub reverse: bool,
    /// Hidden columns, one bit per `Column::index`.
    hidden: u32,
}

impl<S: Column> TableState<S> {
    pub fn desc(&self) -> bool {
        self.sort.natural_desc() != self.reverse
    }

    /// Which columns are on screen now. When the one the table is sorted by goes away, the table
    /// takes another order in its natural direction: no header would show the old one, and some
    /// optional columns are not even collected while hidden.
    pub fn show_only(&mut self, shown: impl Fn(S) -> bool) {
        self.hidden = 0;
        for (i, c) in S::ALL.iter().enumerate() {
            self.hidden |= u32::from(!shown(*c)) << i;
        }
        if !self.is_shown(self.sort) {
            self.sort = self.sort.when_hidden();
            self.reverse = false;
        }
    }

    fn is_shown(&self, c: S) -> bool {
        self.hidden & (1 << c.index()) == 0
    }

    /// Sorts by the next column on screen that sorts, `step` positions at a time (wrapping).
    fn move_sort(&mut self, step: usize) {
        let n = S::ALL.len();
        let from = self.sort.index();
        if let Some(c) = (1..n)
            .map(|k| S::ALL[(from + k * step) % n])
            .find(|c| c.sorts() && self.is_shown(*c))
        {
            self.sort = c;
        }
    }

    pub fn prev_sort(&mut self) {
        self.move_sort(S::ALL.len() - 1);
    }

    pub fn next_sort(&mut self) {
        self.move_sort(1);
    }

    /// The columns that fit in `avail`, with their widths.
    pub(super) fn layout(&self, avail: u16, col_of: impl Fn(S) -> Col) -> TableLayout<S> {
        let shown = S::ALL.len() - self.hidden.count_ones() as usize;
        let mut ids = Vec::with_capacity(shown);
        let mut cols = Vec::with_capacity(shown);
        for &c in S::ALL.iter().filter(|c| self.is_shown(**c)) {
            ids.push(c);
            cols.push(col_of(c));
        }
        let widths = fit(&cols, avail);
        TableLayout { ids, cols, widths }
    }

    pub fn invert(&mut self) {
        self.reverse = !self.reverse;
    }

    /// Clique na coluna da ordem inverte; em outra, ordena por ela.
    pub fn click_col(&mut self, col: usize) {
        if let Some(s) = S::from_index(col).filter(|s| s.sorts() && self.is_shown(*s)) {
            if s == self.sort {
                self.reverse = !self.reverse;
            } else {
                self.sort = s;
                self.reverse = false;
            }
        }
    }
}

/// The shown columns of a table and the width of each one (`None` = left out for lack of room).
pub(super) struct TableLayout<S> {
    ids: Vec<S>,
    cols: Vec<Col>,
    widths: Vec<Option<u16>>,
}

impl<S: Column> TableLayout<S> {
    /// The columns on screen, left to right.
    pub(super) fn on_screen(&self) -> impl Iterator<Item = S> {
        self.ids
            .iter()
            .zip(&self.widths)
            .filter_map(|(c, w)| w.map(|_| *c))
    }
}

impl<S: Column> TableOps for TableState<S> {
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
    let mut on = vec![true; cols.len()];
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
    let (left, right) = match align {
        Align::Left => (0, rem),
        Align::Right => (rem, 0),
        Align::Center => (rem / 2, rem - rem / 2),
    };
    let mut out = String::with_capacity(s.len() + rem);
    out.extend(std::iter::repeat_n(' ', left));
    out.push_str(s);
    out.extend(std::iter::repeat_n(' ', right));
    out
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
    let mut cells = cells.into_iter();
    let mut next = 0;
    // `row_with` asks in column order: skip the cells of hidden columns in between.
    row_with(cols, widths, |i| {
        let cell = cells.nth(i - next);
        next = i + 1;
        cell
    })
}

/// `row` with each visible column's cell built on demand (`cell(i)`, in column order): hidden
/// columns are never formatted. `None` ends the row.
pub(super) fn row_with(
    cols: &[Col],
    widths: &[Option<u16>],
    mut cell: impl FnMut(usize) -> Option<(String, Style)>,
) -> Line<'static> {
    let mut spans = Vec::with_capacity(widths.len() * 2);
    for (i, (c, w)) in cols.iter().zip(widths).enumerate() {
        let Some(w) = w else { continue };
        let Some((s, style)) = cell(i) else { break };
        if !spans.is_empty() {
            spans.push(Span::raw(" "));
        }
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

/// Filtro por nome (substring case-insensitive) ou PID exato, prepared once per list: matching
/// does not allocate for ASCII names (Unicode names fall back to `to_lowercase`).
pub(super) struct NameFilter {
    lower: String,
    /// The filter as a PID, when it is one written the way `u32::to_string` writes it.
    pid: Option<u32>,
}

impl NameFilter {
    pub(super) fn new(filter: &str) -> Self {
        let lower = filter.to_lowercase();
        let canonical = lower.bytes().all(|b| b.is_ascii_digit())
            && (lower.len() == 1 || !lower.starts_with('0'));
        let pid = if canonical { lower.parse().ok() } else { None };
        Self { lower, pid }
    }

    pub(super) fn matches(&self, name: &str, pid: u32) -> bool {
        let f = self.lower.as_str();
        if f.is_empty() || self.pid == Some(pid) {
            return true;
        }
        if name.is_ascii() && f.is_ascii() {
            let (n, f) = (name.as_bytes(), f.as_bytes());
            return n
                .windows(f.len())
                .any(|w| w.iter().zip(f).all(|(a, b)| a.to_ascii_lowercase() == *b));
        }
        name.to_lowercase().contains(f)
    }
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
pub(super) fn render_table<S: Column, T>(
    frame: &mut Frame<'_>,
    area: Rect,
    table: &mut TableState<S>,
    hit: &mut Option<super::ListHit>,
    layout: &TableLayout<S>,
    rows: &[T],
    pid_of: impl Fn(&T) -> u32,
    cell_of: impl Fn(usize, &T, S) -> (String, Style),
) {
    if area.height < 2 || area.width < 4 {
        return;
    }
    let TableLayout { ids, cols, widths } = layout;
    let sorted = ids.iter().position(|c| *c == table.sort);
    let head = Rect::new(area.x, area.y, area.width, 1);
    put(
        frame,
        Paragraph::new(header(cols, widths, sorted.map(|i| (i, table.desc())))),
        head,
        area,
    );
    let body_h = usize::from(area.height - 1);
    let (sel, offset) = table
        .cursor
        .resolve(rows.len(), |i| pid_of(&rows[i]), body_h);
    *hit = Some(super::ListHit {
        header_y: head.y,
        cols: col_ranges(area.x, widths)
            .into_iter()
            .map(|(from, to, i)| (from, to, ids[i].index()))
            .collect(),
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
        let mut line = row_with(cols, widths, |c| Some(cell_of(i, item, ids[c])));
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
mod column_properties {
    use super::*;
    use crate::ui::view::{ProcCol, gpu_tab::GpuCol};
    use proptest::prelude::*;

    /// Whatever is hidden, clicked or stepped through, a table is sorted by a column that is on
    /// screen and sorts; and stepping left undoes stepping right.
    fn check<S: Column + std::fmt::Debug>(steps: &[(u32, u8, usize)], always: S) {
        let mut t = TableState::<S>::default();
        for &(hidden, input, at) in steps {
            t.show_only(|c| c == always || hidden & (1 << c.index()) == 0 || c == S::default());
            match input {
                0 => t.apply(TableInput::PrevSort),
                1 => t.apply(TableInput::NextSort),
                // A header drawn before the column was hidden can still be clicked: ignored.
                2 => {
                    let c = S::ALL[at % S::ALL.len()];
                    let before = (t.sort, t.reverse);
                    t.apply(TableInput::ClickCol(c.index()));
                    if !(t.is_shown(c) && c.sorts()) {
                        assert_eq!((t.sort, t.reverse), before);
                    }
                }
                _ => {
                    let before = t.sort;
                    t.apply(TableInput::NextSort);
                    t.apply(TableInput::PrevSort);
                    assert_eq!(t.sort, before);
                }
            }
            assert!(t.sort.sorts() && t.is_shown(t.sort), "{:?}", t.sort);
        }
    }

    proptest! {
        #[test]
        fn sorted_by_a_column_on_screen(
            steps in proptest::collection::vec((any::<u32>(), 0u8..4, any::<usize>()), 1..20),
        ) {
            check::<ProcCol>(&steps, ProcCol::Name);
            // `Dec` gives its place to `Enc`/`Codec`, which is never hidden.
            check::<GpuCol>(&steps, GpuCol::Encode);
        }
    }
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
    fn name_filter_matches_like_lowercase_contains_or_exact_pid() {
        let reference = |name: &str, pid: u32, filter: &str| {
            let f = filter.to_lowercase();
            f.is_empty() || name.to_lowercase().contains(&f) || pid.to_string() == f
        };
        let names = ["chrome.exe", "MsMpEng.exe", "Ícone.EXE", "svchost.exe", "a"];
        let filters = [
            "", "CHROME", "mpeng", "ícone", "íc", ".exe", "4", "42", "042", "+42", "xyz", "a",
        ];
        for name in names {
            for filter in filters {
                let f = NameFilter::new(filter);
                for pid in [4, 42, 420] {
                    assert_eq!(
                        f.matches(name, pid),
                        reference(name, pid, filter),
                        "{name} {pid} {filter}"
                    );
                }
            }
        }
    }

    #[test]
    fn name_filter_does_not_allocate_on_ascii_names() {
        let f = NameFilter::new("Host");
        let (hits, n) = crate::alloc_count::allocations(|| {
            ["svchost.exe", "explorer.exe", "RuntimeBroker.exe"]
                .iter()
                .filter(|s| f.matches(s, 1234))
                .count()
        });
        assert_eq!((hits, n), (1, 0));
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
