//! Caixa de discos: tabela com modelo, barramento, tipo, capacidade, flags S/P, atividade,
//! resposta, leitura/escrita, IOPS/fila em telas largas, temperatura e notas de causa.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::state::State;
use super::table;
use super::{
    boxed_subject, compact_bytes, empty_box, faded, label, label_raw, line, metric, put,
    temp_color, usage_pct_style, with_window_label, wrap,
};
use crate::fmt::num;
use crate::i18n::tr;
use crate::model::{Disk, Missing};
use crate::ui::theme::th;
use crate::ui::widgets::{Graph, GraphColor};
use crate::win::printable;
// --- Discos ---

/// Ordem de exibição: discos com letra em ordem alfabética (sem letra depois, por número),
/// com os membros de cada Storage Space logo abaixo do disco virtual deles (recolhidos se
/// `fold`). A member whose virtual disk is not known goes last, as a disk of its own. Devolve
/// `(&disco, é_membro)`.
pub(super) fn disk_order(st: &State) -> Vec<(&Disk, bool)> {
    let Some(Ok(list)) = st.fast.as_ref().map(|f| &f.disks) else {
        return Vec::new();
    };
    let mut top: Vec<&Disk> = list.iter().filter(|d| d.pool_member != Ok(true)).collect();
    top.sort_by_key(|d| (d.letters.first().map_or("~", String::as_str), d.number));
    let members = members_with_space(st, list);
    let folded = pool_folded(st, list.len());
    let mut out = Vec::with_capacity(list.len());
    for d in top {
        out.push((d, false));
        if is_space(d) && !folded {
            let own = members.iter().filter(|(_, s)| *s == Some(d.number));
            out.extend(own.map(|(m, _)| (*m, true)));
        }
    }
    let loose = members.iter().filter(|(_, s)| s.is_none());
    out.extend(loose.map(|(m, _)| (*m, false)));
    out
}

fn is_space(d: &Disk) -> bool {
    d.bus == Ok(crate::model::Bus::Spaces)
}

/// Every Storage Spaces member with the number of its virtual disk (`None`: not known, or not in
/// `list`). The slow thread finds it out; a single virtual disk needs no answer.
fn members_with_space<'a>(st: &State, list: &'a [Disk]) -> Vec<(&'a Disk, Option<u32>)> {
    let spaces: Vec<u32> = list
        .iter()
        .filter(|d| is_space(d))
        .map(|d| d.number)
        .collect();
    list.iter()
        .filter(|d| d.pool_member == Ok(true))
        .map(|d| {
            let space = match spaces[..] {
                [only] => Some(only),
                _ => disk_temp(st, d)
                    .and_then(|t| t.space.as_ref()?.as_ref().ok().copied())
                    .filter(|n| spaces.contains(n)),
            };
            (d, space)
        })
        .collect()
}

/// Recolhe os membros do pool por escolha (`d`) ou, no automático, se não couberem.
pub(super) fn pool_folded(st: &State, total: usize) -> bool {
    st.prefs.fold_pool.as_option().unwrap_or(total > 12)
}

/// Marca de uma coluna estreita sem valor: "!" para falha, "?" para estado neutro.
fn missing_mark(m: &Missing) -> String {
    match m {
        Missing::Fail(_) => "!".into(),
        Missing::Neutral(_) => "?".into(),
    }
}

/// Nome curto de um disco na tabela (letras ou `dN`).
fn disk_label(d: &Disk) -> String {
    if d.letters.is_empty() {
        format!("d{}", d.number)
    } else {
        d.letters.join(" ")
    }
}

/// Largura da coluna de temperatura (um estado neutro mais longo vai para as notas).
const DISK_TEMP_W: usize = 8;

/// Temperatura do disco, só se a leitura é do mesmo modelo (disco trocado no mesmo número: a
/// coluna mostra "wait" até a thread lenta reler).
fn disk_temp<'a>(st: &'a State, d: &Disk) -> Option<&'a crate::model::DiskTemp> {
    st.reading_of(d).filter(|r| r.current).map(|r| r.temp)
}

/// Notas embaixo da tabela de discos, inteiras (as colunas não têm espaço para causas): falhas
/// de metadados e de temperatura em vermelho, estados neutros longos em cinza, quebradas em
/// `width` colunas. Só dos discos exibidos.
pub(super) fn disk_notes(st: &State, width: u16) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut note = |name: &str, what: &str, m: &Missing| {
        let style = Style::new().fg(if matches!(m, Missing::Fail(_)) {
            th().fail
        } else {
            th().neutral
        });
        let mark = if matches!(m, Missing::Fail(_)) {
            "! "
        } else {
            ""
        };
        let spans = vec![
            Span::styled(format!("{mark}{} {}: ", tr(name), tr(what)), style),
            Span::styled(printable(&tr(&m.to_string())), style),
        ];
        out.extend(wrap(spans, width, 0, 4));
    };
    if let Some(Err(e)) = st.slow.as_ref().map(|s| &s.disk_temps) {
        note("disks", "temperature", e);
    }
    // Todos os discos, inclusive os membros recolhidos do pool (a falha deles também aparece).
    let all: &[Disk] = st
        .fast
        .as_ref()
        .and_then(|f| f.disks.as_ref().ok())
        .map_or(&[], Vec::as_slice);
    for d in all {
        let name = disk_label(d);
        let fails: [(&str, Option<&Missing>); 5] = [
            ("model", d.model.as_ref().err()),
            ("bus", d.bus.as_ref().err()),
            ("media type", d.ssd.as_ref().err()),
            ("capacity", d.capacity.as_ref().err()),
            ("pool", d.pool_member.as_ref().err()),
        ];
        for (what, m) in fails {
            match m {
                Some(m @ Missing::Fail(_)) => note(&name, what, m),
                // "asleep" e "repouso" cabem na coluna da capacidade (7 cols); textos mais longos
                // vão para a nota em vez de estourar a coluna.
                Some(m @ Missing::Neutral(n)) if tr(n).chars().count() > 7 => {
                    note(&name, what, m);
                }
                _ => {}
            }
        }
        // Which pool a member belongs to ("asleep" is already in the temperature column).
        if let Some(Err(m)) = disk_temp(st, d).and_then(|t| t.space.as_ref())
            && (matches!(m, Missing::Fail(_)) || tr(&m.to_string()).chars().count() > DISK_TEMP_W)
        {
            note(&name, "pool", m);
        }
        if let Err(m @ Missing::Fail(_)) = &d.free {
            note(&name, "free space", m);
        }
        // Contadores de I/O (o mesmo IOCTL): uma nota com a causa, a coluna mostra "! failed".
        if let Some(m) = [&d.active, &d.response, &d.read, &d.write]
            .into_iter()
            .find_map(|m| m.as_ref().err().filter(|e| matches!(e, Missing::Fail(_))))
        {
            note(&name, "I/O counters", m);
        }
        if let Some(t) = disk_temp(st, d)
            && let Err(m) = &t.celsius
            && (matches!(m, Missing::Fail(_)) || tr(&m.to_string()).chars().count() > DISK_TEMP_W)
        {
            note(&name, "temperature", m);
        }
        // Previsão de falha do SMART: aviso em vermelho (não é falha da fonte, é do disco).
        match disk_temp(st, d).map(|t| &t.health) {
            Some(Ok(true)) => note(
                &name,
                "SMART",
                &Missing::Fail("the drive predicts a failure, back up its data".into()),
            ),
            Some(Err(m @ Missing::Fail(_))) => note(&name, "SMART health", m),
            _ => {}
        }
    }
    out
}

pub(super) fn draw_disks(
    frame: &mut Frame<'_>,
    area: Rect,
    st: &State,
    order: &[(&Disk, bool)],
    precomputed_notes: Option<(u16, Vec<Line<'static>>)>,
) {
    let disks = st.fast.as_ref().map(|f| &f.disks);
    let Some(Ok(all)) = disks else {
        empty_box(frame, area, "disks", disks);
        return;
    };
    let members = members_with_space(st, all);
    let folded = pool_folded(st, all.len());
    let right_label = with_window_label(st, &tr("S=sys P=page"));
    let block = boxed_subject("disks", None, &right_label);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    // Atividade (5), resposta (8), leitura e escrita (10 cada) e temperatura (1 ou 2 + "! failed").
    // Depois do nome: barramento (7), tipo (4), capacidade e livre (7 + espaço cada), flags (4)
    // e 2 espaços.
    // Sem largura para tudo (o conhost abre com 120 colunas), saem primeiro barramento, tipo e
    // resposta (as falhas deles continuam nas notas); leitura, escrita e temperatura ficam.
    let compact = inner.width < 12 + 33 + 43;
    // Ainda mais estreito (o piso de 80 colunas): as flags S/P vão junto do nome, para a
    // temperatura não ser cortada.
    let tiny = inner.width < 12 + 14 + 35;
    // Com folga (nome inteiro e a atividade), IOPS e fila entram depois da escrita.
    let wide = inner.width >= 26 + 33 + 54 + 12;
    let (left_w, info_full): (u16, u16) = if tiny {
        (8, 34)
    } else if compact {
        (22, 35)
    } else if wide {
        (33, 54)
    } else {
        (33, 43)
    };
    // O nome encolhe antes de tudo (até 9 cols no piso 80×24 para "! failed" de temperatura
    // caber inteiro); a atividade fica com a sobra. As colunas nunca se sobrepõem.
    let name_min = if tiny { 9 } else { 12 };
    let name_w = inner
        .width
        .saturating_sub(left_w + info_full + 4)
        .clamp(name_min, if wide { 34 } else { 26 });
    let spark_w = inner.width.saturating_sub(name_w + left_w + info_full);
    let info_x = inner.x + name_w + left_w + spark_w;
    let info_w = inner
        .width
        .saturating_sub(name_w + left_w + spark_w)
        .min(info_full);
    let nw = usize::from(name_w);
    // Cabeçalho nas mesmas posições das colunas de cada linha.
    // Pela largura do texto traduzido ("unidade / modelo" tem 16 colunas).
    let full = tr("drive / model");
    let head = if nw > full.chars().count() + 1 {
        full
    } else {
        tr("drive")
    };
    let left_head = if tiny {
        format!("{:>7} ", "cap")
    } else if compact {
        format!("{:>7} {:>7} {:<4}  ", "cap", "free", "flg")
    } else {
        format!(
            "{:<7}{:<4}{:>7} {:>7} {:<4}  ",
            "bus", "typ", "cap", "free", "flg"
        )
    };
    // Cada lado do cabeçalho é uma chave do `i18n` com tradução do mesmo comprimento (as colunas
    // ficam no lugar; teste `cabecalhos_alinhados_tem_o_mesmo_comprimento`).
    line(
        frame,
        vec![label_raw(format!("{head:<nw$}")), label(&left_head)],
        inner.x,
        inner.y,
        name_w + left_w,
        inner,
    );
    if spark_w >= 6 {
        line(
            frame,
            vec![label("active")],
            inner.x + name_w + left_w,
            inner.y,
            spark_w,
            inner,
        );
    }
    let temp_gap = if tiny { " " } else { "  " };
    line(
        frame,
        vec![label(&if compact {
            format!(
                "{:>5}{:>10}{:>10}{temp_gap}{:>tw$}",
                "act",
                "read",
                "write",
                "temp",
                tw = DISK_TEMP_W
            )
        } else if wide {
            format!(
                "{:>5}{:>8}{:>10}{:>10}{:>7}{:>4}  {:>tw$}",
                "act",
                "resp",
                "read",
                "write",
                "iops",
                "q",
                "temp",
                tw = DISK_TEMP_W
            )
        } else {
            format!(
                "{:>5}{:>8}{:>10}{:>10}  {:>tw$}",
                "act",
                "resp",
                "read",
                "write",
                "temp",
                tw = DISK_TEMP_W
            )
        })],
        info_x,
        inner.y,
        info_w,
        inner,
    );
    // As notas (causas) têm linhas reservadas no fim da caixa: os discos que não couberem
    // entram no "+N more", nunca as causas.
    let notes = match precomputed_notes {
        Some((w, n)) if w == inner.width => n,
        _ => disk_notes(st, inner.width),
    };
    let rows = usize::from(inner.height.saturating_sub(1)).saturating_sub(notes.len());
    // Não cabem todos: a última linha avisa quantos ficaram de fora (nada some sem aviso).
    let shown = if order.len() > rows {
        rows.saturating_sub(1)
    } else {
        order.len()
    };
    if shown < order.len() && rows > 0 {
        line(
            frame,
            vec![label(&format!("+{} more", order.len() - shown))],
            inner.x,
            inner.y + 1 + shown as u16,
            inner.width,
            inner,
        );
    }
    for (i, (d, member)) in order.iter().take(shown).enumerate() {
        let y = inner.y + 1 + i as u16;
        let letters = if d.letters.is_empty() {
            format!("d{}", d.number)
        } else {
            d.letters.join(" ")
        };
        let model = d
            .model
            .as_ref()
            .map_or_else(ToString::to_string, |m| printable(m));
        // Estreito: as flags entram no nome, logo depois das letras.
        let tag = match (tiny, d.system, d.pagefile) {
            (true, true, true) => " S P",
            (true, true, false) => " S",
            (true, false, true) => " P",
            _ => "",
        };
        let branch = if *member {
            if order.get(i + 1).is_some_and(|(_, m)| *m) {
                "  ├─ "
            } else {
                "  ╰─ "
            }
        } else {
            ""
        };
        let mut name = if *member {
            format!("{branch}{letters} {model}")
        } else {
            format!("{letters}{tag} {model}")
        };
        if !member && folded && is_space(d) {
            let own = members.iter().filter(|(_, s)| *s == Some(d.number)).count();
            if own > 0 {
                name = format!("{letters} {model} ({own}{}", tr(" members)"));
            }
        }
        // Pela largura no terminal (nome do PnP com caracteres largos não empurra as colunas).
        let name_cell = table::cell(&name, name_w.saturating_sub(1), false);
        // Sem valor: "!" para falha (a causa está nas notas), "?" para estado neutro; a
        // capacidade de um HDD em repouso diz "asleep" se couber em 6 cols no idioma atual.
        let bus = d
            .bus
            .as_ref()
            .map_or_else(missing_mark, ToString::to_string);
        let typ = match &d.ssd {
            Ok(s) => if *s { "SSD" } else { "HDD" }.to_string(),
            // "n/a" (pendrive/ponte USB sem a consulta) cabe na coluna.
            Err(Missing::Neutral(n)) if tr(n).chars().count() <= 3 => tr(n).into_owned(),
            Err(e) => missing_mark(e),
        };
        let cap = match &d.capacity {
            Ok(c) => compact_bytes(*c),
            Err(Missing::Neutral(n)) if tr(n).chars().count() <= 7 => tr(n).into_owned(),
            Err(e) => missing_mark(e),
        };
        let flags = format!(
            "{}{}",
            if d.system { "S " } else { "" },
            if d.pagefile { "P" } else { "" }
        );
        let mut left_spans = Vec::with_capacity(5);
        if *member && let Some(rest) = name_cell.strip_prefix(branch) {
            left_spans.push(Span::styled(branch, Style::new().fg(th().border)));
            left_spans.push(Span::styled(
                format!("{rest} "),
                Style::new().fg(th().label),
            ));
        } else if !member && let Some(rest) = name_cell.strip_prefix(&letters) {
            left_spans.push(Span::styled(
                letters,
                Style::new().fg(th().title).add_modifier(Modifier::BOLD),
            ));
            left_spans.push(Span::styled(format!("{rest} "), Style::new().fg(th().text)));
        } else {
            left_spans.push(Span::styled(
                format!("{name_cell} "),
                Style::new().fg(if *member { th().label } else { th().text }),
            ));
        }
        // Espaço livre: laranja abaixo de 10% do total dos volumes; sem volume, em branco.
        let low_free = matches!(&d.free, Ok((f, t)) if f.saturating_mul(10) < *t);
        let free = match &d.free {
            Ok((f, t)) => Span::styled(
                format!("{:>7} ", compact_bytes(*f)),
                Style::new().fg(if f.saturating_mul(10) < *t {
                    th().disk_low
                } else {
                    th().label
                }),
            ),
            Err(m @ Missing::Fail(_)) => Span::styled(
                format!("{:>7} ", missing_mark(m)),
                Style::new().fg(th().fail),
            ),
            Err(_) => Span::raw(" ".repeat(8)),
        };
        if tiny {
            // Sem lugar para as duas colunas (80 colunas): o espaço livre em laranja substitui a
            // capacidade quando está abaixo de 10%, para o alerta não sumir.
            if low_free {
                left_spans.push(free);
            } else {
                left_spans.push(label(&format!("{cap:>7} ")));
            }
        } else if compact {
            left_spans.push(label(&format!("{cap:>7} ")));
            left_spans.push(free);
            left_spans.push(Span::styled(
                format!("{flags:<4}  "),
                Style::new().fg(th().accent),
            ));
        } else {
            left_spans.push(label(&format!("{bus:<7}{typ:<4}{cap:>7} ")));
            left_spans.push(free);
            left_spans.push(Span::styled(
                format!("{flags:<4}  "),
                Style::new().fg(th().accent),
            ));
        }
        line(frame, left_spans, inner.x, y, name_w + left_w, inner);
        if spark_w > 0
            && let Some(s) = st.disks.get(&d.number)
        {
            let rect = Rect::new(inner.x + name_w + left_w, y, spark_w, 1).intersection(inner);
            let pts = s.window_samples(
                st.prefs.graph_window,
                st.prefs.interval_ms,
                usize::from(rect.width) * 2,
            );
            frame.render_widget(
                Graph::new(&pts, GraphColor::Value).with_baseline(th().dim),
                rect,
            );
        }
        // A causa não cabe na coluna: vai inteira para as notas embaixo da tabela.
        // Right-aligned inside `DISK_TEMP_W` so the right border padding matches the left edge.
        let t = match disk_temp(st, d).map(|t| &t.celsius) {
            Some(Err(Missing::Fail(_))) => Span::styled(
                format!("{:>w$}", tr("! failed"), w = DISK_TEMP_W),
                Style::new().fg(th().fail),
            ),
            Some(Err(m)) if tr(&m.to_string()).chars().count() > DISK_TEMP_W => {
                label_raw(format!("{:>w$}", tr("(below)"), w = DISK_TEMP_W))
            }
            Some(Ok(v)) => Span::styled(
                format!("{:>w$}", format!("{v} °C"), w = DISK_TEMP_W),
                Style::new().fg(temp_color(f64::from(*v), 70.0)),
            ),
            Some(Err(Missing::Neutral(s))) => Span::styled(
                format!("{:>w$}", printable(&tr(s)), w = DISK_TEMP_W),
                Style::new().fg(th().neutral),
            ),
            // Há leitura deste número, mas de outro modelo (disco trocado): espera a releitura.
            None if st.reading_of(d).is_some() => {
                label_raw(format!("{:>w$}", tr("wait"), w = DISK_TEMP_W))
            }
            None => Span::raw(" ".repeat(DISK_TEMP_W)),
        };
        // As quatro vêm do mesmo IOCTL: falhando juntas, "! failed" (causa nas notas) e a
        // temperatura continua no lugar dela.
        // Largura das colunas de I/O (para o "! failed" ocupar o lugar delas).
        let io_w = if compact {
            25
        } else if wide {
            44
        } else {
            33
        };
        let info = match (&d.active, &d.response, &d.read, &d.write) {
            (Err(e), Err(_), Err(_), Err(_)) => vec![
                match e {
                    Missing::Fail(_) => Span::styled(
                        format!("{:<w$}", tr("! failed"), w = io_w),
                        Style::new().fg(th().fail),
                    ),
                    Missing::Neutral(n) => label(&format!("{:<w$}", printable(n), w = io_w)),
                },
                Span::raw(temp_gap),
                t,
            ],
            _ => vec![
                // Valores zerados esmaecidos: os discos com tráfego saltam à vista (falha continua
                // em vermelho).
                faded(
                    match &d.active {
                        Ok(v) => {
                            Span::styled(format!("{:>4}%", num(*v, 0)), usage_pct_style(*v, false))
                        }
                        _ => metric(&d.active, |v| format!("{:>4}%", num(*v, 0))),
                    },
                    d.active.as_ref().is_ok_and(|v| *v < 0.5),
                ),
                if compact {
                    Span::raw("")
                } else {
                    faded(
                        metric(&d.response, |v| format!(" {:>5}ms", num(v * 1000.0, 1))),
                        d.response.as_ref().is_ok_and(|v| *v < 0.000_05),
                    )
                },
                faded(
                    metric(&d.read, |v| format!(" {:>7}/s", compact_bytes(*v as u64))),
                    d.read.as_ref().is_ok_and(|v| *v < 1.0),
                ),
                faded(
                    metric(&d.write, |v| format!(" {:>7}/s", compact_bytes(*v as u64))),
                    d.write.as_ref().is_ok_and(|v| *v < 1.0),
                ),
                if wide {
                    faded(
                        metric(&d.iops, |v| format!(" {:>6}", num(*v, 0))),
                        d.iops.as_ref().is_ok_and(|v| *v < 0.5),
                    )
                } else {
                    Span::raw("")
                },
                if wide {
                    faded(
                        metric(&d.queue, |v| format!(" {v:>3}")),
                        d.queue.as_ref().is_ok_and(|v| *v == 0),
                    )
                } else {
                    Span::raw("")
                },
                Span::raw(temp_gap),
                t,
            ],
        };
        line(frame, info, info_x, y, info_w, inner);
    }
    // Notas (causas inteiras), nas linhas reservadas.
    let first = inner.y + 1 + shown as u16 + u16::from(shown < order.len() && rows > 0);
    for (i, l) in notes.into_iter().enumerate() {
        let y = first + i as u16;
        if y >= inner.y + inner.height {
            break;
        }
        put(
            frame,
            Paragraph::new(l),
            Rect::new(inner.x, y, inner.width, 1),
            inner,
        );
    }
}
