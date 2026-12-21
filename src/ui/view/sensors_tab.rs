//! Aba Sensores: todas as leituras físicas (temperaturas, potência, clocks, fans, SMART) em
//! colunas de jornal com mínimo e máximo da sessão.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::state::{SensorsView, TEMP_HISTORY, TEMP_STEP_MS};
use super::table::{Col, cell, col, dim, draw_scrollbar, fit, flex, header, note, row};
use super::{
    State, boxed, label, line, metric_styled, missing, put, temp_color, text as text_span,
    v_divider,
};
use crate::fmt::num;
use crate::i18n::tr;
use crate::model::{Metric, Missing};
use crate::ui::theme::th;
use crate::ui::widgets::{Graph, GraphColor};
use crate::win::printable;

pub(in crate::ui) enum SensorValue {
    /// Valor, unidade, casas decimais e limite térmico opcional (para cor semântica de temp).
    Num(Metric<f64>, &'static str, usize, Option<f64>),
    Text(Metric<String>),
    /// Motivos de throttling da GPU + flag `power_is_apu` para severidade diferenciada.
    Throttle(Metric<Vec<&'static str>>, bool),
}

/// Identidade de um sensor numérico: a chave do mínimo e do máximo da sessão. Tipada (sem texto
/// montado a cada coleta) e com o modelo do disco, para um disco trocado no mesmo número começar
/// do zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::ui) enum SensorId {
    /// Tctl (AMD) ou pacote (Intel).
    CpuMain,
    /// Posição na lista de CCDs ou núcleos.
    CpuZone(usize),
    CpuPower,
    CpuClock,
    Gpu(u32, GpuSensor),
    BatteryCharge,
    BatteryPower,
    Disk {
        number: u32,
        model: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::ui) enum GpuSensor {
    Temperature,
    Slowdown,
    ThermalMargin,
    Power,
    PowerLimit,
    ClockGraphics,
    ClockSm,
    ClockMem,
    ClockVideo,
    FanPercent(usize),
    FanRpm(usize),
    PcieTx,
    PcieRx,
}

pub(in crate::ui) struct SensorRow {
    pub group: String,
    pub name: String,
    /// Parte literal no final do nome (ex.: modelo do disco), que não passa por `tr`.
    pub raw_tail: Option<String>,
    pub value: SensorValue,
    /// Sensor numérico com mínimo e máximo da sessão.
    pub id: Option<SensorId>,
}

/// Uma leitura no percurso dos sensores: a linha da aba, montada só quando pedida (the session
/// min/max uses `walk_numeric`).
pub(in crate::ui) struct Reading<'a> {
    pub row: &'a dyn Fn() -> SensorRow,
}

type Out<'o> = &'o mut dyn FnMut(Reading<'_>);

/// Unidade, casas decimais e limite térmico (cor semântica da temperatura).
type Fmt = (&'static str, usize, Option<f64>);

/// Sensor numérico: `id` e o valor atual vão para a sessão; a linha, para a aba.
fn sensor(
    out: Out<'_>,
    id: SensorId,
    group: &dyn Fn() -> String,
    name: &dyn Fn() -> String,
    m: Metric<f64>,
    fmt: Fmt,
) {
    sensor_with_tail(out, id, group, name, None, m, fmt);
}

fn sensor_with_tail(
    out: Out<'_>,
    id: SensorId,
    group: &dyn Fn() -> String,
    name: &dyn Fn() -> String,
    raw_tail: Option<&str>,
    m: Metric<f64>,
    (unit, dec, limit): Fmt,
) {
    let tail = raw_tail.map(str::to_string);
    out(Reading {
        row: &move || SensorRow {
            group: group(),
            name: name(),
            raw_tail: tail.clone(),
            value: SensorValue::Num(m.clone(), unit, dec, limit),
            id: Some(id),
        },
    });
}

/// Linha de texto (sem mínimo e máximo); o valor também só é montado quando a aba pede.
fn text(out: Out<'_>, group: &dyn Fn() -> String, name: &str, m: &dyn Fn() -> Metric<String>) {
    out(Reading {
        row: &|| SensorRow {
            group: group(),
            name: name.into(),
            raw_tail: None,
            value: SensorValue::Text(m()),
            id: None,
        },
    });
}

/// Valor numérico que falhou (o sensor inteiro) mostrado como texto, sem mínimo e máximo.
fn failed_num(
    out: Out<'_>,
    group: &dyn Fn() -> String,
    name: &str,
    e: &Missing,
    limit: Option<f64>,
) {
    out(Reading {
        row: &|| SensorRow {
            group: group(),
            name: name.into(),
            raw_tail: None,
            value: SensorValue::Num(Err(e.clone()), "°C", 1, limit),
            id: None,
        },
    });
}

fn model_hash(model: Option<&str>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    model.hash(&mut h);
    h.finish()
}

/// O único percurso dos sensores físicos (CPU, GPU n, discos): a aba monta as linhas a partir
/// dele e a sessão acompanha mínimo e máximo pelos mesmos `SensorId`.
pub(in crate::ui) fn walk(st: &State, out: Out<'_>) {
    let Some(f) = &st.fast else {
        return;
    };
    let cpu = || "CPU".to_string();
    match &f.cpu_sensors {
        Ok(s) => {
            let main = || s.label.to_string();
            sensor(
                out,
                SensorId::CpuMain,
                &cpu,
                &main,
                s.tctl.clone(),
                ("°C", 1, Some(s.limit)),
            );
            match &s.ccds {
                Ok(list) => {
                    for (i, (n, t)) in list.iter().enumerate() {
                        let name = || n.clone();
                        sensor(
                            out,
                            SensorId::CpuZone(i),
                            &cpu,
                            &name,
                            Ok(*t),
                            ("°C", 1, Some(s.limit)),
                        );
                    }
                }
                Err(e) => failed_num(out, &cpu, s.zone, e, Some(s.limit)),
            }
            let power = || "Package power".to_string();
            sensor(
                out,
                SensorId::CpuPower,
                &cpu,
                &power,
                s.package_power.clone(),
                ("W", 1, None),
            );
        }
        Err(e) => text(out, &cpu, "Sensors", &|| Err(e.clone())),
    }
    if let Ok(c) = &f.cpu {
        let clock = || "Clock".to_string();
        sensor(
            out,
            SensorId::CpuClock,
            &cpu,
            &clock,
            c.freq_mhz.clone(),
            ("MHz", 0, None),
        );
    }
    match &f.gpus {
        Ok(list) => {
            for g in list {
                gpu(st, g, out);
            }
        }
        Err(e) => text(out, &|| "GPU".to_string(), "Sensors", &|| Err(e.clone())),
    }
    battery(f, out);
    disks(st, out);
}

fn battery(f: &crate::model::Fast, out: Out<'_>) {
    let grp = || "Battery".to_string();
    match &f.battery {
        Ok(Some(b)) => {
            let status = {
                let base = if b.charging {
                    "AC (charging)"
                } else if b.ac_online {
                    "AC"
                } else {
                    "Discharging"
                };
                if let Some(s) = b.remaining_secs {
                    let h = s / 3600;
                    let m = (s % 3600) / 60;
                    let rem = if h > 0 {
                        format!("{h}h {m:02}m")
                    } else {
                        format!("{m}m")
                    };
                    format!("{} ({rem})", tr(base))
                } else {
                    tr(base).into_owned()
                }
            };
            text(out, &grp, "Status", &|| Ok(status.clone()));
            if let Some(pct) = b.percent {
                sensor(
                    out,
                    SensorId::BatteryCharge,
                    &grp,
                    &|| "Charge".to_string(),
                    Ok(f64::from(pct)),
                    ("%", 0, None),
                );
            }
            if let Some(w) = b.rate_w {
                sensor(
                    out,
                    SensorId::BatteryPower,
                    &grp,
                    &|| "Power".to_string(),
                    Ok(w),
                    ("W", 1, None),
                );
            }
        }
        Err(e) => text(out, &grp, "Status", &|| Err(e.clone())),
        Ok(None) => {}
    }
}

fn gpu(st: &State, g: &crate::model::Gpu, out: Out<'_>) {
    let grp = || format!("GPU {}", g.index);
    // Sem NVML: os sensores dele numa linha, com o motivo.
    if let Some(m) = &g.no_nvml {
        text(out, &grp, "NVML sensors", &|| Err(m.clone()));
        text(out, &grp, "Name", &|| g.name.clone());
        text(out, &grp, "Driver", &|| g.driver.clone());
        return;
    }
    let id = |s: GpuSensor| SensorId::Gpu(g.index, s);
    let u = |m: &Metric<u32>| m.clone().map(f64::from);
    let first = |m: &Metric<(u32, u32)>| m.clone().map(|(a, _)| f64::from(a));
    let slowdown = f64::from(g.temp_slowdown.as_ref().copied().unwrap_or(95));
    let n = |s: &'static str| move || s.to_string();
    sensor(
        out,
        id(GpuSensor::Temperature),
        &grp,
        &n("Temperature"),
        u(&g.temp),
        ("°C", 0, Some(slowdown)),
    );
    sensor(
        out,
        id(GpuSensor::Slowdown),
        &grp,
        &n("Slowdown limit"),
        u(&g.temp_slowdown),
        ("°C", 0, None),
    );
    if !matches!(g.temp_margin, Err(Missing::Neutral(_))) {
        sensor(
            out,
            id(GpuSensor::ThermalMargin),
            &grp,
            &n("Thermal margin"),
            g.temp_margin.clone().map(f64::from),
            ("°C", 0, None),
        );
    }
    let power_name = if g.power_is_apu {
        "Power (APU pkg)"
    } else {
        "Power"
    };
    sensor(
        out,
        id(GpuSensor::Power),
        &grp,
        &n(power_name),
        g.power.clone().map(|(p, _)| p),
        ("W", 1, None),
    );
    let limit = g.power.clone().and_then(|(_, l)| {
        if l > 0.0 {
            Ok(l)
        } else {
            crate::model::neutral("not reported by the driver")
        }
    });
    sensor(
        out,
        id(GpuSensor::PowerLimit),
        &grp,
        &n("Power limit"),
        limit,
        ("W", 0, None),
    );
    sensor(
        out,
        id(GpuSensor::ClockGraphics),
        &grp,
        &n("Graphics clock"),
        first(&g.clock_graphics),
        ("MHz", 0, None),
    );
    sensor(
        out,
        id(GpuSensor::ClockSm),
        &grp,
        &n("SM clock"),
        first(&g.clock_sm),
        ("MHz", 0, None),
    );
    sensor(
        out,
        id(GpuSensor::ClockMem),
        &grp,
        &n("Memory clock"),
        first(&g.clock_mem),
        ("MHz", 0, None),
    );
    sensor(
        out,
        id(GpuSensor::ClockVideo),
        &grp,
        &n("Video clock"),
        first(&g.clock_video),
        ("MHz", 0, None),
    );
    match &g.fans {
        Ok(fans) => {
            for (i, fan) in fans.iter().enumerate() {
                let speed = || format!("Fan {} speed", i + 1);
                sensor(
                    out,
                    id(GpuSensor::FanPercent(i)),
                    &grp,
                    &speed,
                    fan.percent.clone().map(f64::from),
                    ("%", 0, None),
                );
                let rpm = || format!("Fan {} RPM", i + 1);
                sensor(
                    out,
                    id(GpuSensor::FanRpm(i)),
                    &grp,
                    &rpm,
                    fan.rpm.clone().map(f64::from),
                    ("RPM", 0, None),
                );
            }
        }
        Err(e) => text(out, &grp, "Fans", &|| Err(e.clone())),
    }
    text(out, &grp, "P-state", &|| {
        g.pstate.clone().map(|p| format!("P{p}"))
    });
    out(Reading {
        row: &|| SensorRow {
            group: grp(),
            name: "Throttle".into(),
            raw_tail: None,
            value: SensorValue::Throttle(g.throttle.clone(), g.power_is_apu),
            id: None,
        },
    });
    text(out, &grp, "PCIe link", &|| {
        g.pcie_link
            .clone()
            .map(|(gen_, w)| format!("Gen{gen_} x{w}"))
    });
    // Tráfego PCIe (coleta lenta), pela mesma junção de toda a interface (`slow_of`).
    match (st.slow_of(g), st.slow.as_ref().map(|s| &s.gpus)) {
        (Some(s), _) => {
            let mb = |m: &Metric<u64>| m.clone().map(|v| v as f64 / 1e6);
            sensor(
                out,
                id(GpuSensor::PcieTx),
                &grp,
                &n("PCIe TX"),
                mb(&s.pcie_tx),
                ("MB/s", 1, None),
            );
            sensor(
                out,
                id(GpuSensor::PcieRx),
                &grp,
                &n("PCIe RX"),
                mb(&s.pcie_rx),
                ("MB/s", 1, None),
            );
        }
        (None, Some(Err(e))) => text(out, &grp, "PCIe TX/RX", &|| Err(e.clone())),
        (None, _) => {}
    }
    text(out, &grp, "Name", &|| g.name.clone());
    text(out, &grp, "Driver", &|| g.driver.clone());
    text(out, &grp, "VBIOS", &|| g.vbios.clone());
}

fn disks(st: &State, out: Out<'_>) {
    let grp = || "Disks".to_string();
    match st.slow.as_ref().map(|s| &s.disk_temps) {
        Some(Ok(_)) => {
            // Disco que saiu da coleta rápida (USB removido) não aparece; disco trocado no mesmo
            // número espera a releitura (`current`).
            for r in st.disk_readings() {
                let t = r.temp;
                let model = r.disk.and_then(|d| d.model.as_ref().ok());
                let name = || format!("Disk {}", t.number);
                let tail = model.map(|m| format!(" {}", printable(m)));
                fn changed<T>() -> Metric<T> {
                    crate::model::neutral("disk changed: waiting for a new reading")
                }
                let value = if r.current {
                    t.celsius.clone().map(f64::from)
                } else {
                    changed()
                };
                let health = || {
                    if r.current {
                        t.health
                            .clone()
                            .map(|p| if p { "FAILURE PREDICTED" } else { "OK" }.to_string())
                    } else {
                        changed()
                    }
                };
                let id = SensorId::Disk {
                    number: t.number,
                    model: model_hash(model.map(String::as_str)),
                };
                sensor_with_tail(
                    out,
                    id,
                    &grp,
                    &name,
                    tail.as_deref(),
                    value,
                    ("°C", 0, Some(70.0)),
                );
                // Recuada sob o disco da linha de cima (sem repetir o nome inteiro).
                text(out, &grp, "  SMART", &health);
            }
        }
        Some(Err(e)) => text(out, &grp, "Temperature", &|| Err(e.clone())),
        None => text(out, &grp, "Temperature", &|| {
            Err(Missing::Neutral("waiting for the first reading".into()))
        }),
    }
}

/// `walk`'s numeric sensors (identity, current value, is a temperature) in the same order and
/// with the same `SensorId`s, without building rows or cloning metrics: what the session min/max
/// and temperature history need on every collection. Disks only with `include_disks` (their
/// reading changes only with the slow collection). Parity with `walk` is checked in `ui::tests`.
pub(in crate::ui) fn walk_numeric(
    st: &State,
    include_disks: bool,
    out: &mut dyn FnMut(SensorId, Option<f64>, bool),
) {
    let Some(f) = &st.fast else {
        return;
    };
    if let Ok(s) = &f.cpu_sensors {
        out(SensorId::CpuMain, s.tctl.as_ref().ok().copied(), true);
        if let Ok(list) = &s.ccds {
            for (i, (_, t)) in list.iter().enumerate() {
                out(SensorId::CpuZone(i), Some(*t), true);
            }
        }
        out(
            SensorId::CpuPower,
            s.package_power.as_ref().ok().copied(),
            false,
        );
    }
    if let Ok(c) = &f.cpu {
        out(SensorId::CpuClock, c.freq_mhz.as_ref().ok().copied(), false);
    }
    if let Ok(list) = &f.gpus {
        for g in list {
            gpu_numeric(st, g, out);
        }
    }
    if let Ok(Some(b)) = &f.battery {
        if let Some(pct) = b.percent {
            out(SensorId::BatteryCharge, Some(f64::from(pct)), false);
        }
        if let Some(w) = b.rate_w {
            out(SensorId::BatteryPower, Some(w), false);
        }
    }
    if include_disks && matches!(st.slow.as_ref().map(|s| &s.disk_temps), Some(Ok(_))) {
        for r in st.disk_readings() {
            let model = r.disk.and_then(|d| d.model.as_ref().ok());
            let now = if r.current {
                r.temp.celsius.as_ref().ok().map(|&c| f64::from(c))
            } else {
                None
            };
            let id = SensorId::Disk {
                number: r.temp.number,
                model: model_hash(model.map(String::as_str)),
            };
            out(id, now, true);
        }
    }
}

fn gpu_numeric(
    st: &State,
    g: &crate::model::Gpu,
    out: &mut dyn FnMut(SensorId, Option<f64>, bool),
) {
    if g.no_nvml.is_some() {
        return;
    }
    let id = |s: GpuSensor| SensorId::Gpu(g.index, s);
    let u = |m: &Metric<u32>| m.as_ref().ok().map(|&v| f64::from(v));
    let first = |m: &Metric<(u32, u32)>| m.as_ref().ok().map(|&(a, _)| f64::from(a));
    out(id(GpuSensor::Temperature), u(&g.temp), true);
    out(id(GpuSensor::Slowdown), u(&g.temp_slowdown), false);
    if !matches!(g.temp_margin, Err(Missing::Neutral(_))) {
        let v = g.temp_margin.as_ref().ok().map(|&v| f64::from(v));
        out(id(GpuSensor::ThermalMargin), v, false);
    }
    let power = g.power.as_ref().ok();
    out(id(GpuSensor::Power), power.map(|&(p, _)| p), false);
    let limit = power.and_then(|&(_, l)| (l > 0.0).then_some(l));
    out(id(GpuSensor::PowerLimit), limit, false);
    out(
        id(GpuSensor::ClockGraphics),
        first(&g.clock_graphics),
        false,
    );
    out(id(GpuSensor::ClockSm), first(&g.clock_sm), false);
    out(id(GpuSensor::ClockMem), first(&g.clock_mem), false);
    out(id(GpuSensor::ClockVideo), first(&g.clock_video), false);
    if let Ok(fans) = &g.fans {
        for (i, fan) in fans.iter().enumerate() {
            let pct = fan.percent.as_ref().ok().map(|&v| f64::from(v));
            out(id(GpuSensor::FanPercent(i)), pct, false);
            let rpm = fan.rpm.as_ref().ok().map(|&v| f64::from(v));
            out(id(GpuSensor::FanRpm(i)), rpm, false);
        }
    }
    if let Some(s) = st.slow_of(g) {
        let mb = |m: &Metric<u64>| m.as_ref().ok().map(|&v| v as f64 / 1e6);
        out(id(GpuSensor::PcieTx), mb(&s.pcie_tx), false);
        out(id(GpuSensor::PcieRx), mb(&s.pcie_rx), false);
    }
}

/// Todas as linhas da aba, na ordem do percurso.
pub(in crate::ui) fn sensor_rows(st: &State) -> Vec<SensorRow> {
    let mut rows = Vec::new();
    walk(st, &mut |r| rows.push((r.row)()));
    rows
}

/// Largura de uma coluna da aba Sensores com mínimo e máximo e 40 colunas de nome.
const SENSOR_FULL_W: u16 = 40 + 1 + 12 + 1 + 11 + 1 + 11;

const SENSOR_COLS: [Col; 4] = [
    flex("Sensor", 18),
    col("Value", 12, true, 0),
    col("Min", 11, true, 1),
    col("Max", 11, true, 1),
];

/// Temperatura coletada para o painel de gráficos over-time da aba Sensores.
struct TempCard {
    id: SensorId,
    title: String,
    /// Rótulo curto sem modelo de disco (usado quando o nome completo não cabe sem cortar).
    short_title: String,
    now: Option<f64>,
    state_text: Option<String>,
    dec: usize,
    limit: f64,
}

fn temp_cards(rows: &[SensorRow], st: &State) -> Vec<TempCard> {
    let mut out = Vec::new();
    for r in rows {
        let Some(id) = r.id else {
            continue;
        };
        let SensorValue::Num(m, _, dec, Some(limit)) = &r.value else {
            continue;
        };
        let has_hist = st
            .temp_series(id)
            .is_some_and(super::state::TempSeries::has_finite);
        let (now, state_text) = match m {
            Ok(v) => (Some(*v), None),
            Err(Missing::Neutral(s)) if has_hist => (None, Some(tr(s).into_owned())),
            Err(_) if has_hist => (None, Some(tr("! failed").into_owned())),
            Err(_) => continue,
        };
        let (title, short_title) = if r.group == "CPU" {
            let t = format!("CPU {}", printable(&tr(&r.name)));
            (t.clone(), t)
        } else if r.group.starts_with("GPU ") {
            (r.group.clone(), r.group.clone())
        } else {
            let short = printable(&tr(&r.name));
            let mut full = short.clone();
            if let Some(tail) = &r.raw_tail {
                full.push_str(&printable(tail));
            }
            (full, short)
        };
        out.push(TempCard {
            id,
            title,
            short_title,
            now,
            state_text,
            dec: *dec,
            limit: *limit,
        });
    }
    out
}

fn format_span(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}h", secs / 3600)
    } else if secs >= 60 {
        let m = secs / 60;
        let s = secs % 60;
        if s == 0 {
            format!("{m}m")
        } else {
            format!("{m}m{s:02}s")
        }
    } else {
        format!("{secs}s")
    }
}

fn temp_grid_cols(count: usize, inner_w: u16) -> usize {
    const MIN_CELL_W: u16 = 28;
    let max_cols = usize::from((inner_w + 1) / (MIN_CELL_W + 1)).clamp(1, 4);
    if count <= max_cols {
        return count.max(1);
    }
    if count <= 6 && max_cols >= 3 {
        return 3;
    }
    if count <= 8 && max_cols >= 4 {
        return 4;
    }
    max_cols
}

fn draw_temp_graphs(
    frame: &mut Frame<'_>,
    area: Rect,
    cards: &[TempCard],
    st: &mut State,
    full_screen: bool,
) {
    let step_s = TEMP_STEP_MS / 1000;
    let max_span = format_span(TEMP_HISTORY as u64 * step_s);
    let span_s = st.temp_span_secs();
    let span_part = if span_s > 0 {
        format!("{} / {max_span}", format_span(span_s))
    } else {
        format!("max {max_span}")
    };
    let zoom_hint = if full_screen {
        "z table · esc back"
    } else {
        "z zoom"
    };
    let right = format!("{step_s}s/pt · {span_part} · {zoom_hint}");
    let block = boxed("temperatures", &right);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if cards.is_empty() || inner.width < 12 || inner.height < 2 {
        note(
            frame,
            inner,
            Span::styled(
                tr("waiting for the first reading").into_owned(),
                Style::new().fg(th().neutral),
            ),
        );
        if full_screen {
            st.sensors.record(0);
        }
        return;
    }

    let ncols = temp_grid_cols(cards.len(), inner.width);
    let total_rows = cards.len().div_ceil(ncols);

    // Cada linha de gráficos precisa de pelo menos 3 linhas (1 título + 2 de gráfico), ou 2 em
    // terminais muito baixos. Entre duas linhas de gráficos entra 1 linha divisória horizontal.
    let min_card_h: u16 = if inner.height >= 4 { 3 } else { 2 };
    let max_vis_rows =
        usize::from((inner.height.saturating_add(1)) / (min_card_h + 1)).clamp(1, total_rows);

    let (row_offset, vis_rows) = if full_screen {
        let off = st.sensors.clamp(total_rows);
        let vis = max_vis_rows.min(total_rows.saturating_sub(off)).max(1);
        let beyond = total_rows.saturating_sub(off + vis);
        st.sensors.record(beyond);
        (off, vis)
    } else {
        (0, max_vis_rows)
    };

    let sep_rows = vis_rows.saturating_sub(1) as u16;
    let usable_h = inner.height.saturating_sub(sep_rows);
    let base_h = (usable_h / vis_rows as u16).max(2);
    let extra_h = usize::from(usable_h % vis_rows as u16);

    let sep_cols = ncols.saturating_sub(1) as u16;
    let usable_w = inner.width.saturating_sub(sep_cols);
    let base_w = (usable_w / ncols as u16).max(1);
    let extra_w = usize::from(usable_w % ncols as u16);

    let mut cur_y = inner.y;
    for vr in 0..vis_rows {
        let row_idx = row_offset + vr;
        let ch = base_h + u16::from(vr < extra_h);
        if cur_y >= inner.bottom() {
            break;
        }
        let ch = ch.min(inner.bottom().saturating_sub(cur_y));
        let mut cur_x = inner.x;
        for c in 0..ncols {
            let cw = base_w + u16::from(c < extra_w);
            if c > 0 {
                v_divider(frame, cur_x, cur_y, ch, inner);
                cur_x = cur_x.saturating_add(1);
            }
            if let Some(card) = cards.get(row_idx * ncols + c) {
                let cell_rect = Rect::new(cur_x, cur_y, cw, ch).intersection(inner);
                draw_temp_card(frame, cell_rect, card, st);
            }
            cur_x = cur_x.saturating_add(cw);
        }
        cur_y = cur_y.saturating_add(ch);
        if vr + 1 < vis_rows && cur_y < inner.bottom() {
            // Divisor horizontal entre fileiras de gráficos, com cruzamento `┼` nas colunas.
            let fg = th().border;
            let buf = frame.buffer_mut();
            let mut sep_x = inner.x;
            for c in 0..ncols {
                let cw = base_w + u16::from(c < extra_w);
                if c > 0 {
                    if let Some(cell) = buf.cell_mut((sep_x, cur_y)) {
                        cell.set_symbol("┼").set_fg(fg);
                    }
                    sep_x = sep_x.saturating_add(1);
                }
                for dx in 0..cw {
                    if let Some(cell) = buf.cell_mut((sep_x + dx, cur_y)) {
                        cell.set_symbol("┄").set_fg(fg);
                    }
                }
                sep_x = sep_x.saturating_add(cw);
            }
            cur_y = cur_y.saturating_add(1);
        }
    }

    // Se no modo dividido sobraram temperaturas fora da grade, indica discretamente na borda
    // inferior (ou o usuário aperta `z` para ver todos em tela cheia).
    let shown = vis_rows * ncols;
    if !full_screen && cards.len() > shown && area.height >= 2 {
        let hidden = cards.len() - shown;
        let msg = format!(" +{hidden} {} (z) ", tr("more"));
        let w = Span::raw(msg.as_str()).width() as u16;
        if w + 4 < area.width {
            let x = area.right().saturating_sub(w + 2);
            let y = area.bottom().saturating_sub(1);
            line(
                frame,
                vec![Span::styled(msg, Style::new().fg(th().label))],
                x,
                y,
                w,
                area,
            );
        }
    }
}

fn draw_temp_card(frame: &mut Frame<'_>, area: Rect, card: &TempCard, st: &State) {
    if area.width < 8 || area.height < 2 {
        return;
    }
    // Linha de cabeçalho: título à esquerda, leitura atual + (min–max) à direita.
    let val_span = match (card.now, &card.state_text) {
        (Some(v), _) => Span::styled(
            format!("{} °C", num(v, card.dec)),
            Style::new()
                .fg(temp_color(v, card.limit))
                .add_modifier(Modifier::BOLD),
        ),
        (None, Some(s)) => Span::styled(s.clone(), Style::new().fg(th().neutral)),
        (None, None) => Span::styled("-", Style::new().fg(th().neutral)),
    };
    let range_span = st.session_sensor(card.id).map(|(lo, hi)| {
        Span::styled(
            format!(" ({}–{})", num(lo, 0), num(hi, 0)),
            Style::new().fg(th().label),
        )
    });

    let avail_w = usize::from(area.width.saturating_sub(2));
    let val_w = val_span.width();
    let range_w = range_span.as_ref().map_or(0, Span::width);
    let show_range = range_span.is_some() && val_w + range_w + 10 <= avail_w;
    let right_w = val_w + if show_range { range_w } else { 0 };
    let title_room = avail_w.saturating_sub(right_w + 1);
    let chosen = if Span::raw(card.title.as_str()).width() <= title_room {
        card.title.as_str()
    } else {
        card.short_title.as_str()
    };
    let mut title_txt = String::with_capacity(chosen.len().max(title_room));
    let mut tw = 0usize;
    let mut tmp = [0u8; 4];
    for ch in chosen.chars() {
        let cw = Span::raw(&*ch.encode_utf8(&mut tmp)).width();
        if tw + cw > title_room {
            break;
        }
        title_txt.push(ch);
        tw += cw;
    }
    title_txt.extend(std::iter::repeat_n(' ', title_room.saturating_sub(tw)));
    let mut header_spans = vec![
        Span::raw(" "),
        Span::styled(title_txt, Style::new().fg(th().title)),
        Span::raw(" "),
        val_span,
    ];
    if show_range && let Some(rs) = range_span {
        header_spans.push(rs);
    }
    line(frame, header_spans, area.x, area.y, area.width, area);

    // Área do gráfico + rótulo de escala à direita (`90°` no topo, `20°` na base).
    let graph_y = area.y + 1;
    let graph_h = area.height.saturating_sub(1);
    if graph_h == 0 {
        return;
    }
    let scale_w: u16 = if area.width >= 16 { 4 } else { 0 };
    let graph_w = area.width.saturating_sub(2 + scale_w);
    if graph_w > 0 {
        let g_rect = Rect::new(area.x + 1, graph_y, graph_w, graph_h).intersection(area);
        let max_pts = usize::from(g_rect.width) * 2;
        let samples = st
            .temp_series(card.id)
            .map_or_default(|s| s.sample_normalized(card.limit, max_pts));
        let color = if g_rect.height >= 2 {
            GraphColor::Height
        } else {
            GraphColor::Value
        };
        frame.render_widget(Graph::new(&samples, color).with_baseline(th().dim), g_rect);
    }
    if scale_w > 0 {
        let sx = area.x + 1 + graph_w;
        let hi_lbl = Span::styled(
            format!("{:>3}°", card.limit.round() as i32),
            Style::new().fg(th().label),
        );
        line(frame, vec![hi_lbl], sx, graph_y, scale_w, area);
        if graph_h >= 2 {
            let lo_lbl = Span::styled(" 20°", Style::new().fg(th().label));
            line(
                frame,
                vec![lo_lbl],
                sx,
                graph_y + graph_h - 1,
                scale_w,
                area,
            );
        }
    }
}

pub(super) fn draw_sensors(frame: &mut Frame<'_>, area: Rect, st: &mut State) {
    let all = sensor_rows(st);
    match st.sensors_view {
        SensorsView::GraphsOnly => {
            let cards = temp_cards(&all, st);
            draw_temp_graphs(frame, area, &cards, st, true);
        }
        SensorsView::TableOnly => {
            draw_sensor_table(frame, area, all, st, false);
        }
        SensorsView::Split => {
            let cards = temp_cards(&all, st);
            if cards.is_empty() || area.height < 20 {
                draw_sensor_table(frame, area, all, st, false);
                return;
            }
            // Wide terminals (>= 110 cols): structured side-by-side view with all text sensors on
            // the left and tall temperature graphs on the right; narrow terminals fall back to
            // stacked top/bottom.
            if area.width >= 110 {
                let left_w = (area.width * 48 / 100)
                    .clamp(58, 108)
                    .min(area.width.saturating_sub(42));
                let [left_area, right_area] =
                    Layout::horizontal([Constraint::Length(left_w), Constraint::Min(36)])
                        .areas(area);
                draw_sensor_table(frame, left_area, all, st, true);
                draw_temp_graphs(frame, right_area, &cards, st, false);
            } else if area.height < 22 {
                draw_sensor_table(frame, area, all, st, false);
            } else {
                let ncols = temp_grid_cols(cards.len(), area.width.saturating_sub(2));
                let grows = cards.len().div_ceil(ncols);
                let ideal_h = (grows as u16) * 3 + (grows.saturating_sub(1) as u16) + 2;
                let max_h = (area.height * 40 / 100).max(6);
                let graphs_h = ideal_h.min(max_h).min(area.height.saturating_sub(10));
                let table_h = area.height.saturating_sub(graphs_h);
                let table_area = Rect::new(area.x, area.y, area.width, table_h);
                let graphs_area = Rect::new(area.x, area.y + table_h, area.width, graphs_h);
                draw_sensor_table(frame, table_area, all, st, false);
                draw_temp_graphs(frame, graphs_area, &cards, st, false);
            }
        }
    }
}

fn draw_sensor_table(
    frame: &mut Frame<'_>,
    area: Rect,
    all: Vec<SensorRow>,
    st: &mut State,
    single_col: bool,
) {
    let total_sensors = all.len();
    // Rolagem (↑↓, PgUp/PgDn, rodinha) só quando nem com colunas tudo cabe.
    let offset = st.sensors.clamp(total_sensors);
    let rows: Vec<SensorRow> = all.into_iter().skip(offset).collect();
    let title = if offset > 0 {
        format!("from row {} · session min · max (r resets)", offset + 1)
    } else {
        "session min · max (r resets)".to_string()
    };
    let block = boxed("sensors", &title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if rows.is_empty() {
        note(
            frame,
            inner,
            Span::styled(
                tr("waiting for the first collection").into_owned(),
                Style::new().fg(th().neutral),
            ),
        );
        return;
    }
    // Colunas de jornal (modo tabela inteira) ou lista estruturada única (lado esquerdo do Split).
    let h = usize::from(inner.height.saturating_sub(1)).max(1);
    let groups = rows.windows(2).filter(|w| w[0].group != w[1].group).count() + 1;
    let roomy = usize::from((inner.width + 3) / (SENSOR_FULL_W + 3));
    let split = !single_col && groups <= roomy;
    let gap = 3u16;
    let min_w = 18 + 1 + 12;
    let fits = if single_col {
        1
    } else {
        usize::from((inner.width + gap) / (min_w + gap)).max(1)
    };
    let geometry = |ncols: usize| {
        let cw = (inner.width.saturating_sub(gap * (ncols as u16 - 1))) / ncols as u16;
        (cw, fit(&SENSOR_COLS, cw))
    };
    // Pré-calcula as linhas de cada sensor uma única vez por largura de coluna (evita recalcular
    // durante a distribuição e depois no desenho de cada célula).
    // Start from a lower bound (every sensor takes at least one line of a column of `h`): the
    // column count only grows, so it settles on the same layout with fewer renders.
    let mut ncols = rows.len().div_ceil(h).clamp(1, fits);
    let (mut cw, mut widths, mut rendered, mut layout);
    loop {
        (cw, widths) = geometry(ncols);
        rendered = rows
            .iter()
            .map(|r| sensor_lines(r, cw, &widths, st))
            .collect::<Vec<_>>();
        layout = sensor_layout(&rows, h, split, |i| rendered[i].len().saturating_sub(1));
        let want = layout.len().clamp(1, fits);
        if want <= ncols {
            break;
        }
        ncols = want;
    }
    // Não cabem nem com as colunas mais estreitas: a última linha avisa quantos ficaram fora.
    let sensor_of = |it: &SensorItem| match it {
        SensorItem::Row(i) | SensorItem::Cause(i, _) => Some(*i),
        _ => None,
    };
    let beyond: std::collections::BTreeSet<usize> = layout
        .iter()
        .skip(ncols)
        .flatten()
        .filter_map(sensor_of)
        .collect();
    let mut hidden_after = beyond.len();
    st.sensors.record(hidden_after);
    if !beyond.is_empty()
        && let Some(last) = layout.get_mut(ncols - 1)
    {
        // A linha do aviso sai da última coluna; o corte recua até o fim de um sensor inteiro
        // (nem sensor pela metade, nem título solto antes do aviso).
        let mut keep = h.saturating_sub(1).min(last.len());
        let cut_sensor = |k: usize| last.get(k).and_then(sensor_of);
        while keep > 0
            && (cut_sensor(keep).is_some() && cut_sensor(keep) == cut_sensor(keep - 1)
                || matches!(last[keep - 1], SensorItem::Title(..) | SensorItem::Blank))
        {
            keep -= 1;
        }
        let mut hidden = beyond;
        hidden.extend(last[keep..].iter().filter_map(sensor_of));
        hidden_after = hidden.len();
        st.sensors.record(hidden_after);
        last.truncate(keep);
        last.push(SensorItem::More(hidden_after));
    }
    if (offset > 0 || hidden_after > 0) && area.width >= 2 && inner.height >= 2 {
        let visible = total_sensors.saturating_sub(offset + hidden_after).max(1);
        draw_scrollbar(
            frame,
            area.right() - 1,
            inner.y + 1,
            inner.height - 1,
            offset,
            visible,
            total_sensors,
        );
    }
    for (col_i, items) in layout.iter().enumerate().take(ncols) {
        let x = inner.x + col_i as u16 * (cw + gap);
        put(
            frame,
            Paragraph::new(header(&SENSOR_COLS, &widths, None)),
            Rect::new(x, inner.y, cw, 1),
            inner,
        );
        for (y, item) in items.iter().enumerate() {
            let at = Rect::new(x, inner.y + 1 + y as u16, cw, 1);
            match item {
                SensorItem::Blank => {}
                SensorItem::More(n) => {
                    note(frame, at, label(&format!("+{n} more (taller terminal)")));
                }
                SensorItem::Title(i, cont) => {
                    let group = printable(&tr(&rows[*i].group));
                    let t = if *cont {
                        format!("{group} (cont.)")
                    } else {
                        group
                    };
                    put(
                        frame,
                        Paragraph::new(Span::styled(
                            t,
                            Style::new().fg(th().accent).add_modifier(Modifier::BOLD),
                        )),
                        at,
                        inner,
                    );
                }
                // Each line is drawn once: moved out instead of cloned.
                SensorItem::Cause(i, k) => {
                    if let Some(l) = rendered[*i].get_mut(*k + 1) {
                        put(frame, Paragraph::new(std::mem::take(l)), at, inner);
                    }
                }
                SensorItem::Row(i) => {
                    if let Some(l) = rendered[*i].first_mut() {
                        put(frame, Paragraph::new(std::mem::take(l)), at, inner);
                    }
                }
            }
        }
    }
}

/// Item de uma coluna da aba Sensores (índices em `rows`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SensorItem {
    Blank,
    /// Título do grupo do sensor `i`; `true` = continuação de outra coluna.
    Title(usize, bool),
    Row(usize),
    /// Linha `k` (a partir da 2ª) do sensor `i`: nome ou valor longo quebrado.
    Cause(usize, usize),
    /// Sensores que não couberam (só na última coluna).
    More(usize),
}

/// Espaço das colunas de valor, mínimo e máximo (com as folgas).
fn value_room(widths: &[Option<u16>]) -> usize {
    widths[1..]
        .iter()
        .flatten()
        .map(|w| usize::from(*w) + 1)
        .sum::<usize>()
        .saturating_sub(1)
}

/// O valor do sensor como texto (número com unidade, texto, estado ou falha).
fn value_span(r: &SensorRow) -> Span<'static> {
    match &r.value {
        SensorValue::Num(m, unit, dec, limit) => {
            let color = match (m, limit) {
                (Ok(v), Some(lim)) => temp_color(*v, *lim),
                _ => th().text,
            };
            metric_styled(m, color, |v| format!("{} {unit}", num(*v, *dec)))
        }
        SensorValue::Throttle(m, is_apu) => match m {
            Ok(v) if v.is_empty() => {
                Span::styled(tr("none").into_owned(), super::throttle_style(v, *is_apu))
            }
            Ok(v) => Span::styled(
                printable(&tr(&v.join(", "))),
                super::throttle_style(v, *is_apu),
            ),
            Err(e) => missing(e),
        },
        SensorValue::Text(m) => match m {
            Ok(v) if r.name.trim() == "SMART" && v == "OK" => {
                Span::styled(v.clone(), Style::new().fg(th().ok))
            }
            Ok(v) if r.name.trim() == "SMART" && v == "FAILURE PREDICTED" => Span::styled(
                tr(v).into_owned(),
                Style::new().fg(th().fail).add_modifier(Modifier::BOLD),
            ),
            Err(e) => missing(e),
            Ok(v) => text_span(printable(v)),
        },
    }
}

/// Todas as linhas de um sensor, nada cortado: na forma comum, uma linha (nome, valor, mínimo,
/// máximo). Nome mais largo que a coluna: o nome quebra nas linhas de cima e os valores vêm na
/// última. Valor (ou causa) mais largo que as colunas de valor: vai inteiro para as linhas de
/// baixo, quebrado por palavra.
fn sensor_lines(r: &SensorRow, cw: u16, widths: &[Option<u16>], st: &State) -> Vec<Line<'static>> {
    let (value, lo, hi) = match &r.value {
        SensorValue::Num(_, unit, dec, _) => {
            let f = |v: f64| format!("{} {unit}", num(v, *dec));
            let mm = r.id.and_then(|id| st.session_sensor(id));
            let (lo, hi) = mm.map_or((String::new(), String::new()), |(a, b)| (f(a), f(b)));
            (value_span(r), lo, hi)
        }
        SensorValue::Text(_) | SensorValue::Throttle(..) => {
            (value_span(r), String::new(), String::new())
        }
    };
    let mut name = printable(&tr(&r.name));
    if let Some(tail) = &r.raw_tail {
        name.push_str(&printable(tail));
    }
    let name_w = usize::from(widths[0].unwrap_or(0));
    let mut out = Vec::new();
    let name_fits = Span::raw(name.as_str()).width() <= name_w;
    if !name_fits {
        out.extend(super::wrap(
            vec![Span::styled(name.clone(), Style::new().fg(th().label))],
            cw,
            0,
            2,
        ));
    }
    let shown_name = if name_fits { name } else { String::new() };
    let room = value_room(widths);
    if value.width() > room {
        if name_fits {
            out.push(Line::from(Span::styled(
                shown_name,
                Style::new().fg(th().label),
            )));
        }
        out.extend(super::wrap(vec![value], cw, 2, 2));
    } else if value.width() > usize::from(widths[1].unwrap_or(0)) {
        // Valor que não cabe na coluna dele ocupa também as de mínimo e máximo, começando onde
        // a coluna do valor começa (alinhado à direita, pularia para baixo do "Max").
        out.push(Line::from(vec![
            Span::styled(
                cell(&shown_name, name_w as u16, false),
                Style::new().fg(th().label),
            ),
            Span::raw(" "),
            Span::styled(cell(&value.content, room as u16, false), value.style),
        ]));
    } else {
        out.push(row(
            &SENSOR_COLS,
            widths,
            vec![
                dim(shown_name),
                (value.content.to_string(), value.style),
                dim(lo),
                dim(hi),
            ],
        ));
    }
    out
}

/// Distribui os sensores em colunas de `h` linhas (puro, para teste).
/// `split`: cada grupo começa numa coluna nova.
/// `extra(i)`: linhas de causa embaixo do sensor `i`.
pub(super) fn sensor_layout(
    rows: &[SensorRow],
    h: usize,
    split: bool,
    extra: impl Fn(usize) -> usize,
) -> Vec<Vec<SensorItem>> {
    let h = h.max(2);
    let mut cols: Vec<Vec<SensorItem>> = vec![Vec::new()];
    let mut last_group: Option<&str> = None;
    for (i, r) in rows.iter().enumerate() {
        let cur = cols.last_mut().expect("uma coluna");
        if last_group != Some(r.group.as_str()) {
            last_group = Some(&r.group);
            let len = rows[i..].iter().take_while(|x| x.group == r.group).count();
            // Linha em branco + título + ao menos 2 sensores (ou o grupo todo, se menor).
            let need = usize::from(!cur.is_empty()) + 1 + len.min(2);
            if !cur.is_empty() && (split || cur.len() + need > h) {
                cols.push(Vec::new());
            } else if !cur.is_empty() {
                cur.push(SensorItem::Blank);
            }
            cols.last_mut()
                .expect("uma coluna")
                .push(SensorItem::Title(i, false));
        } else if cur.len() >= h {
            cols.push(vec![SensorItem::Title(i, true)]);
        }
        cols.last_mut()
            .expect("uma coluna")
            .push(SensorItem::Row(i));
        for k in 0..extra(i) {
            if cols.last().is_some_and(|c| c.len() >= h) {
                cols.push(vec![SensorItem::Title(i, true)]);
            }
            cols.last_mut()
                .expect("uma coluna")
                .push(SensorItem::Cause(i, k));
        }
    }
    cols
}
