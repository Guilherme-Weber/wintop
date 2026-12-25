//! Caixa de rede compacta: placas ativas com link, taxas, máximo da sessão e gráfico espelhado.

use std::collections::HashMap;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::state::{MinMax, Series, State};
use super::{
    boxed_subject, empty_box, faded, failed, label, line, metric_styled, missing, put, sep, text,
    with_window_label, wrap,
};
use crate::fmt::{bits, bytes};
use crate::i18n::tr;
use crate::model::{Missing, Nic, WifiInfo};
use crate::ui::theme::th;
use crate::ui::widgets::{Graph, GraphColor};
use crate::win::printable;

/// Escala mínima da rede (100 Kbps): ruído de poucos bytes não parece tráfego.
const NET_FLOOR: f64 = 100_000.0;
// --- Rede ---

/// Taxa de rede na unidade do config (bits por segundo, como o Task Manager, ou bytes).
pub(super) fn net_rate(in_bytes: bool, bits_per_s: f64) -> String {
    if in_bytes {
        format!("{}/s", bytes((bits_per_s / 8.0).max(0.0) as u64))
    } else {
        bits(bits_per_s)
    }
}

/// Linha(s) de detalhes Wi-Fi (SSID, padrão, banda/canal, sinal/RSSI, segurança), quebradas em
/// `width`. Só aparece em interfaces Wi-Fi conectadas.
fn wifi_lines(w: &WifiInfo, width: u16) -> Vec<Line<'static>> {
    let mut spans = Vec::new();
    if !w.ssid.is_empty() {
        spans.extend([label("SSID "), text(printable(&w.ssid)), sep()]);
    }
    spans.push(Span::styled(w.standard, Style::new().fg(th().accent)));
    match (w.band, w.channel) {
        (Some(b), Some(ch)) => {
            spans.extend([sep(), text(b), label(" ch "), text(ch.to_string())]);
        }
        (Some(b), None) => spans.extend([sep(), text(b)]),
        (None, Some(ch)) => spans.extend([sep(), label("ch "), text(ch.to_string())]),
        (None, None) => {}
    }
    let sig_color = if w.signal_pct >= 70 {
        th().ok
    } else if w.signal_pct >= 40 {
        th().warn
    } else {
        th().fail
    };
    spans.extend([
        sep(),
        label("signal "),
        Span::styled(format!("{}%", w.signal_pct), Style::new().fg(sig_color)),
    ]);
    if let Some(dbm) = w.rssi_dbm {
        spans.push(label(&format!(" ({dbm} dBm)")));
    }
    spans.extend([sep(), label(w.security)]);
    wrap(spans, width, 0, 2)
}

/// Rede compacta: por placa, 1 linha de identificação (nome, descrição, link, erros), detalhes
/// Wi-Fi (quando 802.11 conectada) e 1 de taxas (↑/↓ com o máximo da sessão e a escala comum); o
/// gráfico espelhado só entra com altura sobrando (upload em cima, download embaixo). Placas
/// desconectadas numa linha só.
pub(super) fn draw_net(frame: &mut Frame<'_>, area: Rect, st: &State) {
    let nics = st.fast.as_ref().map(|f| &f.nics);
    let Some(Ok(list)) = nics else {
        empty_box(frame, area, "net", nics);
        return;
    };
    let right_label = with_window_label(st, &tr("↑ send  ↓ receive"));
    let block = boxed_subject("net", None, &right_label);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    // Só o estado neutro ("disconnected") vai para a linha de desconectadas; falha aparece.
    let (down, up): (Vec<_>, Vec<_>) = list.iter().partition(|n| {
        matches!(n.link, Err(Missing::Neutral(_))) && !failed(&n.send) && !failed(&n.recv)
    });
    // Linhas fixas por placa: identificação + taxas com largura fixa para os valores não
    // ficarem andando para a esquerda e para a direita conforme a velocidade muda.
    const RATE_W: usize = 10;
    let push_dir = |spans: &mut Vec<Span<'static>>,
                    prefix: &'static str,
                    m: &crate::model::Metric<f64>,
                    color: ratatui::style::Color,
                    mm: Option<&MinMax>,
                    padded: bool| {
        spans.push(Span::styled(prefix, Style::new().fg(color)));
        spans.push(faded(
            metric_styled(m, color, |v| {
                let s = net_rate(st.prefs.net_bytes, *v);
                if padded { format!("{s:>RATE_W$}") } else { s }
            }),
            m.as_ref().is_ok_and(|v| *v < 1.0),
        ));
        if let Some((_, hi)) = mm.copied().and_then(MinMax::get) {
            let s = net_rate(st.prefs.net_bytes, hi);
            if padded {
                spans.push(label(&format!("  max {s:>RATE_W$}")));
            } else {
                spans.push(label(&format!(" max {s}")));
            }
        }
    };
    let rate_lines = |n: &Nic| -> Vec<Line<'static>> {
        let both_ok = n.send.is_ok() && n.recv.is_ok();
        let send_mm = st.session.send.get(&n.alias);
        let recv_mm = st.session.recv.get(&n.alias);
        if both_ok && inner.width >= 76 {
            // Wide / zoomed box: single fixed-column line (`↑` + `↓` + room for inline `scale`).
            let mut spans = Vec::with_capacity(8);
            push_dir(&mut spans, "↑ ", &n.send, th().net_send, send_mm, true);
            push_dir(&mut spans, "   ↓ ", &n.recv, th().net_recv, recv_mm, true);
            vec![Line::from(spans)]
        } else if both_ok && inner.width >= 46 {
            // Standard Overview box: two vertically aligned fixed-width rows (`↑` over `↓`) so
            // current/max columns never shift horizontally and `scale` always fits inline on row 2.
            let mut up_spans = Vec::with_capacity(4);
            let mut dn_spans = Vec::with_capacity(4);
            push_dir(&mut up_spans, "↑ ", &n.send, th().net_send, send_mm, true);
            push_dir(&mut dn_spans, "↓ ", &n.recv, th().net_recv, recv_mm, true);
            vec![Line::from(up_spans), Line::from(dn_spans)]
        } else {
            // Very narrow terminal (80x24 / 120x30) or error state: wrap compactly.
            let mut spans = Vec::with_capacity(8);
            push_dir(&mut spans, "↑ ", &n.send, th().net_send, send_mm, false);
            push_dir(&mut spans, "  ↓ ", &n.recv, th().net_recv, recv_mm, false);
            wrap(spans, inner.width, 0, 2)
        }
    };
    let fixed: Vec<(Vec<Line<'static>>, Vec<Line<'static>>)> = up
        .iter()
        .map(|n| {
            let wifi = n
                .wifi
                .as_ref()
                .map_or_else(Vec::new, |w| wifi_lines(w, inner.width));
            (wifi, rate_lines(n))
        })
        .collect();
    let need = |k: usize| -> u16 {
        fixed
            .iter()
            .take(k)
            .map(|(w, r)| (1 + w.len() + r.len()) as u16)
            .sum()
    };
    let reserved = u16::from(!down.is_empty());
    let room = inner.height.saturating_sub(reserved);
    let mut shown = up.len();
    while shown > 0 && need(shown) > room.saturating_sub(u16::from(shown < up.len())) {
        shown -= 1;
    }
    let more = shown < up.len();
    let bottom_rows = reserved.max(u16::from(more));
    let room = inner.height.saturating_sub(bottom_rows);
    // Sobra repartida entre as placas como gráfico espelhado (só a partir de 2 linhas).
    let spare = room.saturating_sub(need(shown));
    // Os gráficos ocupam toda a sobra (sem espaço vazio embaixo); com mais de uma placa, uma
    // linha em branco as separa.
    let gaps = shown.saturating_sub(1) as u16;
    let gap = gaps > 0 && spare >= gaps + 2 * shown as u16;
    let graph_h = if shown > 0 {
        spare.saturating_sub(if gap { gaps } else { 0 }) / shown as u16
    } else {
        0
    };
    let mut y = inner.y;
    for (k, (n, (wifi, rates))) in up.iter().zip(fixed).take(shown).enumerate() {
        if gap && k > 0 {
            y += 1;
        }
        // Identificação: nome e descrição à esquerda, erros e link à direita.
        let mut right = Vec::new();
        match &n.errors {
            Ok((0, 0)) => {}
            Ok((rx, tx)) => right.push(Span::styled(
                format!("errors ↓{rx} ↑{tx}  "),
                Style::new().fg(th().fail),
            )),
            Err(e) => right.extend([label("errors "), missing(e), Span::raw("  ")]),
        }
        right.push(label("link "));
        // Em Wi-Fi com TX ≠ RX, mostra os dois; senão o link único (como Ethernet).
        if let Some(w) = &n.wifi
            && w.tx_rate_bps > 0
            && w.rx_rate_bps > 0
            && w.tx_rate_bps != w.rx_rate_bps
        {
            right.push(Span::styled(
                format!(
                    "↑{} ↓{}",
                    bits(w.tx_rate_bps as f64),
                    bits(w.rx_rate_bps as f64)
                ),
                Style::new().fg(th().ok),
            ));
        } else {
            right.push(metric_styled(&n.link, th().ok, |v| bits(*v as f64)));
        }
        let right = Line::from(right);
        let rw = (right.width() as u16).min(inner.width);
        line(
            frame,
            vec![
                text(printable(&n.alias)).add_modifier(Modifier::BOLD),
                Span::styled(
                    format!("  {}", printable(&n.description)),
                    Style::new().fg(th().label),
                ),
            ],
            inner.x,
            y,
            inner.width.saturating_sub(rw + 1),
            inner,
        );
        put(
            frame,
            Paragraph::new(right).right_aligned(),
            Rect::new(inner.x, y, inner.width, 1),
            inner,
        );
        y += 1;
        for l in wifi {
            put(
                frame,
                Paragraph::new(l),
                Rect::new(inner.x, y, inner.width, 1),
                inner,
            );
            y += 1;
        }
        // The graph scale goes at the right end of the (last) rate line when it fits there, so
        // the graph keeps every row below; otherwise it takes its own row above the graph (never
        // over the latest peaks).
        let scale = (graph_h >= 2).then(|| {
            let n_samples = usize::from(inner.width) * 2;
            let peak = |m: &HashMap<String, Series>| {
                m.get(&n.alias).map_or(0.0, |s| {
                    s.window_max(st.prefs.graph_window, st.prefs.interval_ms, n_samples)
                })
            };
            let scale = peak(&st.send).max(peak(&st.recv)).max(NET_FLOOR);
            (
                scale,
                label(&format!("scale {}", net_rate(st.prefs.net_bytes, scale))),
            )
        });
        let scale_inline = scale.as_ref().is_some_and(|(_, s)| {
            let last = rates.last().map_or(0, Line::width);
            last + 2 + s.width() <= usize::from(inner.width)
        });
        let rate_rows = rates.len();
        for (i, l) in rates.into_iter().enumerate() {
            put(
                frame,
                Paragraph::new(l),
                Rect::new(inner.x, y, inner.width, 1),
                inner,
            );
            if scale_inline
                && i + 1 == rate_rows
                && let Some((_, s)) = &scale
            {
                put(
                    frame,
                    Paragraph::new(s.clone()).right_aligned(),
                    Rect::new(inner.x, y, inner.width, 1),
                    inner,
                );
            }
            y += 1;
        }
        if let Some((scale, scale_label)) = scale {
            // Upload and download always get the same height; an odd leftover row stays blank
            // at the bottom.
            let (graph_y, half) = if scale_inline {
                (y, graph_h / 2)
            } else if graph_h >= 3 {
                put(
                    frame,
                    Paragraph::new(scale_label).right_aligned(),
                    Rect::new(inner.x, y, inner.width, 1),
                    inner,
                );
                (y + 1, (graph_h - 1) / 2)
            } else {
                (y, graph_h / 2)
            };
            for (series, color, top, h, inverted) in [
                (st.send.get(&n.alias), th().net_send, graph_y, half, false),
                (
                    st.recv.get(&n.alias),
                    th().net_recv,
                    graph_y + half,
                    half,
                    true,
                ),
            ] {
                if let Some(s) = series {
                    let rect = Rect::new(inner.x, top, inner.width, h).intersection(inner);
                    let pts = s.window_samples(
                        st.prefs.graph_window,
                        st.prefs.interval_ms,
                        usize::from(rect.width) * 2,
                    );
                    // Linha de base apagada no meio: placa parada continua com o eixo visível.
                    let g = Graph::new(&pts, GraphColor::Fixed(color))
                        .with_scale(scale)
                        .with_baseline(th().dim);
                    let g = if inverted { g.inverted() } else { g };
                    frame.render_widget(g, rect);
                }
            }
            y += graph_h;
        }
    }
    if !down.is_empty() || more {
        let names: Vec<String> = down.iter().map(|n| printable(&n.alias)).collect();
        let mut spans = Vec::new();
        if more {
            spans.push(label(&format!("+{} more  ", up.len() - shown)));
        }
        if !names.is_empty() {
            spans.extend([
                label("disconnected: "),
                Span::styled(names.join(", "), Style::new().fg(th().neutral)),
            ]);
        }
        line(
            frame,
            spans,
            inner.x,
            inner.y + inner.height.saturating_sub(1),
            inner.width,
            inner,
        );
    }
}
