//! Catálogo de métricas: o único percurso sobre os snapshots (`Fast`, `Slow`, `Fps`).
//!
//! Cada métrica aparece uma vez aqui, com a chave estável (`memory.standby`, `disk.3.free`), o
//! rótulo do diagnóstico e o formatador do valor. O `--check` (texto e JSON), o log de debug e o
//! rodapé (`has_failure`) consomem este percurso: uma métrica nova declarada aqui chega aos três,
//! e nenhum deles pode esquecer uma que os outros mostram.
//!
//! O formatador só roda quando o visitante pede o texto (`Shown::Ok`): o rodapé e o debug, que só
//! olham as falhas, não montam o valor de nenhuma métrica; alocam só chaves e títulos de
//! dispositivos (teste `rodape_procura_falhas_sem_formatar_metricas`).

use crate::fmt::{bits, bytes, num, pct};
use crate::model::{
    Battery, Cpu, CpuSensors, Disk, DiskTemp, Fast, Fps, FrameSource, Game, Gpu, GpuSlow, Memory,
    Metric, Missing, Nic, OwnUsage, Slow, VramBreakdown,
};
use crate::win::printable;

/// Valor de uma métrica no percurso.
pub enum Shown<'a> {
    /// Com valor: o texto do diagnóstico, montado só se for pedido.
    Ok(&'a dyn Fn() -> String),
    Missing(&'a Missing),
}

/// Uma métrica: chave estável dentro do bloco ou dispositivo (vazia = a fonte inteira, quando a
/// coleta do bloco falhou), rótulo do diagnóstico e valor.
pub struct Item<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub value: Shown<'a>,
}

impl Item<'_> {
    pub fn err(&self) -> Option<&Missing> {
        match self.value {
            Shown::Ok(_) => None,
            Shown::Missing(m) => Some(m),
        }
    }
}

/// Quem percorre o catálogo. `section` abre um bloco (uma fonte: `cpu`, `disks`); `device`, um
/// dispositivo dentro dele (`disk.3`, com a chave completa); `metric`, cada métrica.
pub trait Visitor {
    fn section(&mut self, _key: &str, _title: &str) {}
    fn device(&mut self, _key: &str, _title: &str) {}
    fn metric(&mut self, item: Item<'_>);
}

/// Chave completa de cada métrica no percurso: `<dispositivo ou bloco>.<métrica>`
/// (`disk.3.free`, `memory.standby`); a fonte inteira (chave vazia) é só o bloco (`disks`).
#[derive(Default)]
pub struct KeyPath {
    section: String,
    device: Option<String>,
}

impl KeyPath {
    pub fn section(&mut self, key: &str) {
        key.clone_into(&mut self.section);
        self.device = None;
    }

    pub fn device(&mut self, key: &str) {
        self.device = Some(key.to_string());
    }

    pub fn in_device(&self) -> bool {
        self.device.is_some()
    }

    pub fn key(&self, item: &str) -> String {
        let base = self.device.as_deref().unwrap_or(&self.section);
        if item.is_empty() {
            base.to_string()
        } else {
            format!("{base}.{item}")
        }
    }
}

fn metric<T>(
    v: &mut dyn Visitor,
    key: &str,
    label: &str,
    m: &Metric<T>,
    show: impl Fn(&T) -> String,
) {
    match m {
        Ok(x) => v.metric(Item {
            key,
            label,
            value: Shown::Ok(&|| show(x)),
        }),
        Err(e) => v.metric(Item {
            key,
            label,
            value: Shown::Missing(e),
        }),
    }
}

/// Métrica que sempre tem valor (tempo ligado, FPS real do frame gen).
fn always(v: &mut dyn Visitor, key: &str, label: &str, show: impl Fn() -> String) {
    v.metric(Item {
        key,
        label,
        value: Shown::Ok(&show),
    });
}

/// A coleta inteira do bloco falhou: uma métrica sem chave com a causa.
fn source_failed(v: &mut dyn Visitor, label: &str, e: &Missing) {
    v.metric(Item {
        key: "",
        label,
        value: Shown::Missing(e),
    });
}

fn of_total(used: u64, total: u64) -> String {
    format!(
        "{} / {} ({})",
        bytes(used),
        bytes(total),
        pct(used as f64 / total.max(1) as f64 * 100.0)
    )
}

fn yes_no(v: bool) -> String {
    if v { "yes" } else { "no" }.into()
}

/// A métrica falhou (não basta estar sem valor: o estado neutro não conta).
fn any_fail(visit: impl FnOnce(&mut dyn Visitor)) -> bool {
    struct AnyFail(bool);
    impl Visitor for AnyFail {
        fn metric(&mut self, item: Item<'_>) {
            if !self.0 {
                self.0 = matches!(item.err(), Some(Missing::Fail(_)));
            }
        }
    }
    let mut a = AnyFail(false);
    visit(&mut a);
    a.0
}

impl Cpu {
    pub fn visit(&self, v: &mut dyn Visitor) {
        metric(v, "name", "Name", &self.name, Clone::clone);
        metric(v, "topology", "Topology", &self.topology, |t| {
            format!(
                "{} socket(s), {} cores, {} logical; L1 {}, L2 {}, L3 {}",
                t.sockets,
                t.cores,
                t.logical,
                bytes(t.l1),
                bytes(t.l2),
                bytes(t.l3)
            )
        });
        metric(v, "base_mhz", "Base speed", &self.base_mhz, |m| {
            format!("{m} MHz")
        });
        metric(
            v,
            "virtualization",
            "Virtualization",
            &self.virtualization,
            |on| if *on { "enabled" } else { "disabled" }.into(),
        );
        metric(v, "usage", "Total usage", &self.usage, |x| pct(*x));
        metric(
            v,
            "per_logical",
            "Usage per logical processor",
            &self.per_logical,
            |l| {
                let list: Vec<String> = l.iter().map(|x| format!("{x:.0}")).collect();
                format!("{} logical: {}", l.len(), list.join(" "))
            },
        );
        metric(v, "kernel", "Kernel share", &self.kernel, |x| pct(*x));
        metric(
            v,
            "kernel_per_logical",
            "Kernel per logical processor",
            &self.kernel_per_logical,
            |l| format!("{} logical", l.len()),
        );
        metric(v, "freq_mhz", "Current speed", &self.freq_mhz, |x| {
            format!("{x:.0} MHz")
        });
        metric(
            v,
            "freq_per_logical",
            "Speed per logical",
            &self.freq_per_logical,
            |f| {
                if f.is_empty() {
                    return "0 logical".into();
                }
                let (lo, hi) = f
                    .iter()
                    .fold((f64::MAX, 0.0_f64), |(a, b), x| (a.min(*x), b.max(*x)));
                format!("{} logical, {lo:.0}-{hi:.0} MHz (peak {hi:.0})", f.len())
            },
        );
        metric(
            v,
            "counts",
            "Processes / threads / handles",
            &self.counts,
            |n| format!("{} / {} / {}", n.processes, n.threads, n.handles),
        );
        let up = self.uptime.as_secs();
        always(v, "uptime", "Up time", || {
            format!(
                "{}d {:02}:{:02}:{:02}",
                up / 86400,
                up / 3600 % 24,
                up / 60 % 60,
                up % 60
            )
        });
    }

    pub fn has_failure(&self) -> bool {
        any_fail(|v| self.visit(v))
    }
}

impl CpuSensors {
    pub fn visit(&self, v: &mut dyn Visitor) {
        metric(v, "tctl", self.label, &self.tctl, |x| {
            format!("{} °C (limit {} °C)", num(*x, 1), num(self.limit, 0))
        });
        // Static labels for the known zones: the footer walks this every frame.
        let zone: std::borrow::Cow<'_, str> = match self.zone {
            "CCD" => "CCD temperatures".into(),
            "Core" => "Core temperatures".into(),
            z => format!("{z} temperatures").into(),
        };
        metric(v, "ccds", &zone, &self.ccds, |l| {
            l.iter()
                .map(|(n, t)| format!("{n} {} °C", num(*t, 1)))
                .collect::<Vec<_>>()
                .join(", ")
        });
        metric(
            v,
            "package_power",
            "Package power",
            &self.package_power,
            |x| format!("{} W", num(*x, 1)),
        );
    }

    pub fn has_failure(&self) -> bool {
        any_fail(|v| self.visit(v))
    }
}

impl Memory {
    pub fn visit(&self, v: &mut dyn Visitor) {
        let total = self.total.as_ref().ok().copied();
        metric(v, "total", "Total", &self.total, |t| bytes(*t));
        metric(v, "used", "In use", &self.used, |u| match total {
            Some(t) => of_total(*u, t),
            None => bytes(*u),
        });
        metric(v, "commit", "Committed / limit", &self.commit, |(c, l)| {
            format!("{} / {}", bytes(*c), bytes(*l))
        });
        metric(
            v,
            "commit_peak",
            "Commit peak (boot)",
            &self.commit_peak,
            |x| bytes(*x),
        );
        metric(v, "compressed", "Compressed", &self.compressed, |c| {
            if c.compressed > 0 && c.uncompressed > c.compressed {
                let ratio = c.uncompressed as f64 / c.compressed as f64;
                format!(
                    "{} (~{} uncompressed, {}x)",
                    bytes(c.compressed),
                    bytes(c.uncompressed),
                    num(ratio, 1)
                )
            } else {
                bytes(c.compressed)
            }
        });
        metric(v, "cached", "Cached", &self.cached, |x| bytes(*x));
        metric(v, "standby", "Standby", &self.standby, |x| bytes(*x));
        metric(v, "modified", "Modified", &self.modified, |x| bytes(*x));
        metric(v, "paged_pool", "Paged pool", &self.paged_pool, |x| {
            bytes(*x)
        });
        metric(
            v,
            "nonpaged_pool",
            "Non-paged pool",
            &self.nonpaged_pool,
            |x| bytes(*x),
        );
        metric(
            v,
            "pagefile_usage",
            "Page file usage",
            &self.pagefile_usage,
            |(u, t)| of_total(*u, *t),
        );
        metric(v, "paging", "Paging (in / out)", &self.paging, |(i, o)| {
            format!("{} / {} pages/s", num(*i, 0), num(*o, 0))
        });
        metric(v, "hardware", "Hardware", &self.hardware, |hw| {
            let mut parts = vec![hw.kind.to_string()];
            if let Some(spd) = hw.speed_mt {
                parts.push(format!("{spd} MT/s"));
            }
            parts.push(match hw.form_factor {
                Some(ff) => format!("{}/{} slots ({ff})", hw.slots_used, hw.slots_total),
                None => format!("{}/{} slots", hw.slots_used, hw.slots_total),
            });
            parts.join(", ")
        });
        metric(
            v,
            "hardware_reserved",
            "Hardware reserved",
            &self.hardware_reserved,
            |x| bytes(*x),
        );
        metric(v, "bad_pages", "Bad RAM pages", &self.bad_pages, |n| {
            if *n > 0 {
                format!("{n} (hardware fault)")
            } else {
                "0".into()
            }
        });
    }

    pub fn has_failure(&self) -> bool {
        any_fail(|v| self.visit(v))
    }
}

impl Disk {
    /// Título do dispositivo no diagnóstico: número, letras e papéis.
    pub fn title(&self) -> String {
        let mut tags = self.letters.join(" ");
        if self.system {
            tags.push_str(" system");
        }
        if self.pagefile {
            tags.push_str(" page-file");
        }
        format!("Disk {} {}", self.number, tags.trim())
            .trim_end()
            .to_string()
    }

    pub fn visit(&self, v: &mut dyn Visitor) {
        metric(v, "model", "Model", &self.model, Clone::clone);
        metric(v, "bus", "Bus", &self.bus, ToString::to_string);
        metric(v, "ssd", "Type", &self.ssd, |s| {
            if *s { "SSD" } else { "HDD" }.into()
        });
        metric(v, "capacity", "Capacity", &self.capacity, |x| bytes(*x));
        metric(v, "free", "Free space", &self.free, |(f, t)| {
            format!("{} of {}", bytes(*f), bytes(*t))
        });
        metric(
            v,
            "pool_member",
            "Storage Spaces member",
            &self.pool_member,
            |m| yes_no(*m),
        );
        metric(v, "active", "Active time", &self.active, |x| pct(*x));
        metric(v, "read", "Read", &self.read, |x| {
            format!("{}/s", bytes(*x as u64))
        });
        metric(v, "write", "Write", &self.write, |x| {
            format!("{}/s", bytes(*x as u64))
        });
        metric(
            v,
            "response",
            "Average response time",
            &self.response,
            |x| format!("{} ms", num(x * 1000.0, 2)),
        );
        metric(v, "iops", "IOPS", &self.iops, |x| num(*x, 0));
        metric(v, "queue", "Queue depth", &self.queue, ToString::to_string);
    }

    pub fn has_failure(&self) -> bool {
        any_fail(|v| self.visit(v))
    }
}

impl Nic {
    pub fn visit(&self, v: &mut dyn Visitor) {
        metric(v, "link", "Link", &self.link, |x| bits(*x as f64));
        if let Some(w) = &self.wifi {
            always(v, "wifi", "Wi-Fi", || {
                let mut parts = Vec::new();
                if !w.ssid.is_empty() {
                    parts.push(w.ssid.clone());
                }
                parts.push(w.standard.to_string());
                match (w.band, w.channel) {
                    (Some(b), Some(ch)) => parts.push(format!("{b} ch {ch}")),
                    (Some(b), None) => parts.push(b.to_string()),
                    (None, Some(ch)) => parts.push(format!("ch {ch}")),
                    (None, None) => {}
                }
                match w.rssi_dbm {
                    Some(dbm) => parts.push(format!("{}% ({dbm} dBm)", w.signal_pct)),
                    None => parts.push(format!("{}%", w.signal_pct)),
                }
                parts.push(w.security.to_string());
                if w.tx_rate_bps > 0 && w.rx_rate_bps > 0 {
                    parts.push(format!(
                        "TX {} / RX {}",
                        bits(w.tx_rate_bps as f64),
                        bits(w.rx_rate_bps as f64)
                    ));
                }
                parts.join(" · ")
            });
        }
        metric(v, "send", "Send", &self.send, |x| bits(*x));
        metric(v, "recv", "Receive", &self.recv, |x| bits(*x));
        metric(v, "errors", "Packet errors", &self.errors, |(rx, tx)| {
            format!("in {rx}, out {tx}")
        });
    }

    pub fn has_failure(&self) -> bool {
        any_fail(|v| self.visit(v))
    }
}

/// Keys and labels of the first fans (percent key, percent label, RPM key, RPM label): no
/// `format!` on the footer's walk.
const FAN_KEYS: [[&str; 4]; 8] = {
    macro_rules! fan {
        ($i:literal) => {
            [
                concat!("fan", $i, ".percent"),
                concat!("Fan ", $i, " (%)"),
                concat!("fan", $i, ".rpm"),
                concat!("Fan ", $i, " (RPM)"),
            ]
        };
    }
    [
        fan!(0),
        fan!(1),
        fan!(2),
        fan!(3),
        fan!(4),
        fan!(5),
        fan!(6),
        fan!(7),
    ]
};

impl Gpu {
    pub fn visit(&self, v: &mut dyn Visitor) {
        let used_total = |(u, t): &(u64, u64)| format!("{} / {}", bytes(*u), bytes(*t));
        let percent = |x: &u32| format!("{x}%");
        metric(v, "name", "Name", &self.name, Clone::clone);
        metric(v, "driver", "Driver", &self.driver, Clone::clone);
        metric(v, "usage", "Usage", &self.usage, percent);
        metric(
            v,
            "dedicated",
            "Dedicated VRAM (WDDM)",
            &self.dedicated,
            used_total,
        );
        metric(v, "shared", "Shared memory", &self.shared, used_total);
        if self.unified_video {
            metric(v, "video_codec", "Video codec", &self.encoder, percent);
        } else {
            metric(v, "encoder", "Encoder", &self.encoder, percent);
            metric(v, "decoder", "Decoder", &self.decoder, percent);
        }
        metric(
            v,
            "other_engine",
            "Other engine (busiest)",
            &self.other_engine,
            |(t, x)| format!("{} {x}%", printable(t)),
        );
        if self.unified_video {
            metric(
                v,
                "other_engine_2",
                "Other engine (2nd)",
                &self.other_engine_2,
                |(t, x)| format!("{} {x}%", printable(t)),
            );
        }
        // Sem NVML, as métricas só do NVML não existem: uma linha com o motivo no lugar delas.
        if let Some(why) = &self.no_nvml {
            source_failed(v, "NVML", why);
            return;
        }
        let clock = |(c, m): &(u32, u32)| {
            if *m > 0 {
                format!("{c} / {m} MHz")
            } else {
                format!("{c} MHz (max not reported)")
            }
        };
        metric(v, "vbios", "VBIOS", &self.vbios, Clone::clone);
        metric(
            v,
            "mem_activity",
            "Memory activity",
            &self.mem_activity,
            percent,
        );
        metric(
            v,
            "physical",
            "Physical VRAM (NVML)",
            &self.physical,
            |[u, f, res, t]| {
                format!(
                    "used {}, free {}, reserved {}, total {}",
                    bytes(*u),
                    bytes(*f),
                    bytes(*res),
                    bytes(*t)
                )
            },
        );
        metric(v, "temp", "Temperature", &self.temp, |x| format!("{x} °C"));
        metric(
            v,
            "temp_slowdown",
            "Slowdown limit",
            &self.temp_slowdown,
            |x| format!("{x} °C"),
        );
        metric(v, "temp_margin", "Thermal margin", &self.temp_margin, |x| {
            format!("{x} °C")
        });
        metric(
            v,
            "clock_graphics",
            "Graphics clock",
            &self.clock_graphics,
            clock,
        );
        metric(v, "clock_sm", "SM clock", &self.clock_sm, clock);
        metric(v, "clock_mem", "Memory clock", &self.clock_mem, clock);
        metric(v, "clock_video", "Video clock", &self.clock_video, clock);
        let power_label = if self.power_is_apu {
            "Power / limit (APU package)"
        } else {
            "Power / limit"
        };
        metric(v, "power", power_label, &self.power, |(p, l)| {
            if *l > 0.0 {
                format!("{} / {} W", num(*p, 1), num(*l, 0))
            } else {
                format!("{} W (limit not reported)", num(*p, 1))
            }
        });
        metric(v, "fans", "Fans", &self.fans, |l| {
            format!("{} fans", l.len())
        });
        if let Ok(fans) = &self.fans {
            for (i, fan) in fans.iter().enumerate() {
                let dynamic;
                let [kp, lp, kr, lr]: [&str; 4] = if let Some(l) = FAN_KEYS.get(i) {
                    *l
                } else {
                    dynamic = [
                        format!("fan{i}.percent"),
                        format!("Fan {i} (%)"),
                        format!("fan{i}.rpm"),
                        format!("Fan {i} (RPM)"),
                    ];
                    [&dynamic[0], &dynamic[1], &dynamic[2], &dynamic[3]]
                };
                metric(v, kp, lp, &fan.percent, percent);
                metric(v, kr, lr, &fan.rpm, |x| format!("{x} RPM"));
            }
        }
        metric(
            v,
            "pcie_link",
            "PCIe link (gen, width)",
            &self.pcie_link,
            |(generation, w)| format!("Gen{generation} x{w}"),
        );
        metric(v, "pstate", "P-state", &self.pstate, |x| format!("P{x}"));
        metric(v, "throttle", "Throttle reasons", &self.throttle, |l| {
            if l.is_empty() {
                "none".into()
            } else {
                l.join(", ")
            }
        });
    }

    pub fn has_failure(&self) -> bool {
        any_fail(|v| self.visit(v))
    }
}

impl OwnUsage {
    pub fn visit(&self, v: &mut dyn Visitor) {
        metric(v, "cpu", "wintop CPU (whole system)", &self.cpu, |x| {
            format!("{}%", num(*x, 3))
        });
        metric(
            v,
            "private_ws",
            "wintop memory (private WS)",
            &self.private_ws,
            |x| bytes(*x),
        );
        metric(v, "commit", "wintop committed memory", &self.commit, |x| {
            bytes(*x)
        });
    }

    pub fn has_failure(&self) -> bool {
        any_fail(|v| self.visit(v))
    }
}

impl Game {
    pub fn title(&self) -> String {
        let source = match self.source {
            FrameSource::Approx => " (approx.: game opened before wintop)",
            FrameSource::Pipe => " (RTSS pipe)",
            FrameSource::Etw => " (ETW)",
        };
        format!(
            "Game: {} (PID {}, {}){source}",
            self.name, self.pid, self.api
        )
    }

    pub fn visit(&self, v: &mut dyn Visitor) {
        metric(v, "resolution", "Resolution", &self.resolution, |(x, y)| {
            format!("{x}x{y}")
        });
        metric(v, "fps", "FPS", &self.fps, |x| num(*x, 1));
        if let Some(fg) = &self.framegen {
            always(v, "real_fps", "Real FPS (frame gen)", || {
                let mult = fg.ratio_text().map_or(String::new(), |m| format!(" ({m})"));
                format!("{}{mult}", num(fg.real_fps, 1))
            });
        }
        metric(
            v,
            "frametime",
            "Frametime avg / min / max",
            &self.frametime,
            |(a, lo, hi)| format!("{} / {} / {} ms", num(*a, 2), num(*lo, 2), num(*hi, 2)),
        );
        metric(v, "lows", "1% / 0.1% low", &self.lows, |(a, b)| {
            format!("{} / {} FPS", num(*a, 1), num(*b, 1))
        });
        metric(
            v,
            "gpu_time",
            "GPU active / GPU frame",
            &self.gpu_time,
            |(a, b)| format!("{} / {} ms", num(*a, 2), num(*b, 2)),
        );
        if let Some((busy, wait)) = self.cpu_time {
            always(v, "cpu_time", "CPU busy / wait", || {
                format!("{} / {} ms", num(busy, 2), num(wait, 2))
            });
        }
        if let Some(lat) = self.render_latency_ms {
            always(v, "render_latency", "Render latency (approx.)", || {
                format!("{} ms (Reflex PCL, approx.)", num(lat, 1))
            });
        }
        metric(v, "bound", "Limited by", &self.bound, ToString::to_string);
    }

    pub fn has_failure(&self) -> bool {
        any_fail(|v| self.visit(v))
    }
}

impl GpuSlow {
    pub fn visit(&self, v: &mut dyn Visitor) {
        self.visit_device(v);
        if let Some(procs) = self.procs.as_deref() {
            metric(v, "procs", "Processes", procs, |l| {
                let busy = l
                    .iter()
                    .filter(|p| p.engines.as_ref().is_ok_and(|e| !e.is_empty()))
                    .count();
                format!("{} processes, {busy} with engine samples", l.len())
            });
            // As engines são uma fonte própria (PDH): a falha delas conta como falha.
            if let Ok(l) = procs {
                let engines: Metric<()> = l
                    .iter()
                    .find_map(|x| {
                        x.engines
                            .as_ref()
                            .err()
                            .filter(|e| matches!(e, Missing::Fail(_)))
                    })
                    .map_or(Ok(()), |e| Err(e.clone()));
                metric(v, "engines", "Engines", &engines, |()| {
                    "per-process engine counters".into()
                });
            }
        }
    }

    /// The GPU's own metrics (PCIe, VRAM, shared), without the per-process list.
    fn visit_device(&self, v: &mut dyn Visitor) {
        let vram = |b: &VramBreakdown| {
            let parts: Vec<String> = b
                .segments
                .iter()
                .map(|(k, x)| format!("{} {}", k.label(), bytes(*x)))
                .collect();
            format!("{} ({} processes)", parts.join(", "), b.processes.len())
        };
        metric(v, "pcie_tx", "PCIe TX", &self.pcie_tx, |x| {
            format!("{}/s", bytes(*x))
        });
        metric(v, "pcie_rx", "PCIe RX", &self.pcie_rx, |x| {
            format!("{}/s", bytes(*x))
        });
        metric(v, "vram", "VRAM by kind", &self.vram, vram);
        metric(v, "shared", "Shared by kind", &self.shared, vram);
    }

    /// Falha nas métricas desta GPU (VRAM, shared e, se `skip_pcie == false`, PCIe); exclui
    /// `procs`/`engines`, que pertencem apenas à aba GPU (not even walked: no process scan).
    pub fn has_failure(&self, skip_pcie: bool) -> bool {
        any_fail(|v| {
            struct Filter<'a>(&'a mut dyn Visitor, bool);
            impl Visitor for Filter<'_> {
                fn section(&mut self, key: &str, title: &str) {
                    self.0.section(key, title);
                }
                fn device(&mut self, key: &str, title: &str) {
                    self.0.device(key, title);
                }
                fn metric(&mut self, item: Item<'_>) {
                    if !(self.1 && matches!(item.key, "pcie_tx" | "pcie_rx")) {
                        self.0.metric(item);
                    }
                }
            }
            let mut f = Filter(v, skip_pcie);
            self.visit_device(&mut f);
        })
    }
}

impl DiskTemp {
    pub fn visit(&self, v: &mut dyn Visitor) {
        let source = self.source;
        metric(v, "temp", "Temperature", &self.celsius, |c| {
            format!("{c} °C ({source})")
        });
        metric(v, "health", "SMART health", &self.health, |p| {
            if *p { "FAILURE PREDICTED" } else { "OK" }.into()
        });
        if let Some(space) = &self.space {
            metric(v, "space", "Storage Space", space, |n| format!("disk {n}"));
        }
    }

    pub fn has_failure(&self) -> bool {
        any_fail(|v| self.visit(v))
    }
}

/// Bloco com uma lista de dispositivos.
fn devices<T>(v: &mut dyn Visitor, list: &Metric<Vec<T>>, each: impl Fn(&mut dyn Visitor, &T)) {
    match list {
        Err(e) => source_failed(v, "collector", e),
        Ok(l) => {
            for d in l {
                each(v, d);
            }
        }
    }
}

/// Bloco com um único valor.
fn single<T>(
    v: &mut dyn Visitor,
    m: &Metric<T>,
    source: &str,
    each: impl Fn(&mut dyn Visitor, &T),
) {
    match m {
        Err(e) => source_failed(v, source, e),
        Ok(x) => each(v, x),
    }
}

impl Battery {
    pub fn visit(&self, v: &mut dyn Visitor) {
        always(v, "battery", "Battery", || {
            let mut parts = Vec::with_capacity(4);
            parts.push(if self.charging {
                "AC (charging)".to_string()
            } else if self.ac_online {
                "AC".to_string()
            } else {
                "Battery".to_string()
            });
            if let Some(p) = self.percent {
                parts.push(format!("{p}%"));
            }
            if let Some(w) = self.rate_w {
                parts.push(format!("{w:+.1} W"));
            }
            if let Some(s) = self.remaining_secs {
                let h = s / 3600;
                let m = (s % 3600) / 60;
                parts.push(if h > 0 {
                    format!("{h}h {m:02}m remaining")
                } else {
                    format!("{m}m remaining")
                });
            }
            parts.join(" · ")
        });
    }
}

impl Fast {
    pub fn visit(&self, v: &mut dyn Visitor) {
        v.section("cpu", "CPU");
        single(v, &self.cpu, "collector", |v, c| c.visit(v));
        v.section("cpu_sensors", "CPU sensors");
        single(v, &self.cpu_sensors, "PawnIO", |v, s| s.visit(v));
        v.section("memory", "Memory");
        single(v, &self.memory, "collector", |v, m| m.visit(v));
        v.section("disks", "Disks");
        devices(v, &self.disks, |v, d| {
            v.device(&format!("disk.{}", d.number), &d.title());
            d.visit(v);
        });
        v.section("nics", "Network");
        devices(v, &self.nics, |v, n| {
            v.device(
                &format!("nic.{}", n.alias),
                &format!("{} ({})", n.alias, n.description),
            );
            n.visit(v);
        });
        v.section("gpus", "GPU");
        devices(v, &self.gpus, |v, g| {
            v.device(&format!("gpu.{}", g.index), &format!("GPU {}", g.index));
            g.visit(v);
        });
        match &self.battery {
            Ok(Some(b)) => {
                v.section("power", "Power");
                b.visit(v);
            }
            Err(e) => {
                v.section("power", "Power");
                source_failed(v, "Battery", e);
            }
            Ok(None) => {}
        }
        v.section("own", "Diagnostics");
        single(v, &self.own, "wintop usage", |v, o| o.visit(v));
    }
}

impl Slow {
    pub fn visit(&self, v: &mut dyn Visitor) {
        v.section("slow.gpus", "GPU (slow thread)");
        devices(v, &self.gpus, |v, g| {
            v.device(&format!("gpu.{}", g.index), &format!("GPU {}", g.index));
            g.visit(v);
        });
        if self.procs.is_some() || self.proc_conns.is_some() || self.proc_net.is_some() {
            v.section("slow.procs", "Processes");
        }
        if let Some(p) = &self.procs {
            metric(v, "", "Process list", p, |l| {
                let cpu: f64 = l.iter().map(|p| p.cpu).sum();
                format!("{} processes, CPU sum {cpu:.1}%", l.len())
            });
        }
        // Sources of optional columns, read only while they are on screen.
        for (key, label, m) in [
            ("connections", "Socket tables", &self.proc_conns),
            ("network", "Network session", &self.proc_net),
        ] {
            if let Some(m) = m {
                metric(v, key, label, m, |()| "OK".into());
            }
        }
        v.section("slow.disk_temps", "Disk temperature");
        devices(v, &self.disk_temps, |v, t| {
            v.device(&format!("disk.{}", t.number), &format!("Disk {}", t.number));
            t.visit(v);
        });
    }
}

impl Fps {
    pub fn visit(&self, v: &mut dyn Visitor) {
        v.section("rtss", "FPS (RTSS)");
        metric(v, "status", "RTSS", &self.rtss, ToString::to_string);
        metric(v, "pipe", "Frametime pipe", &self.pipe, |(n, c)| {
            format!("{n} instances, {c} clients")
        });
        metric(v, "etw", "ETW frames", &self.etw, ToString::to_string);
        match &self.game {
            Err(e) => v.metric(Item {
                key: "game",
                label: "Game",
                value: Shown::Missing(e),
            }),
            Ok(g) => {
                v.device("game", &g.title());
                g.visit(v);
            }
        }
    }

    /// Fontes em falha no bloco de jogo (`rtss`, `pipe`, `etw` e, com jogo lido, métricas).
    pub fn failing_sources(&self) -> usize {
        fn failed<T>(m: &Result<T, Missing>) -> bool {
            matches!(m, Err(Missing::Fail(_)))
        }
        usize::from(failed(&self.rtss))
            + usize::from(failed(&self.pipe))
            + usize::from(failed(&self.etw))
            + usize::from(self.game.as_ref().is_ok_and(Game::has_failure))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Junta as chaves completas de um percurso.
    #[derive(Default)]
    struct Keys {
        path: KeyPath,
        keys: Vec<String>,
    }

    impl Visitor for Keys {
        fn section(&mut self, key: &str, _: &str) {
            self.path.section(key);
        }
        fn device(&mut self, key: &str, _: &str) {
            self.path.device(key);
        }
        fn metric(&mut self, item: Item<'_>) {
            self.keys.push(self.path.key(item.key));
        }
    }

    fn unique(keys: &[String]) {
        let mut sorted = keys.to_vec();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), keys.len(), "chave repetida: {keys:?}");
    }

    #[test]
    fn chaves_do_catalogo_sao_unicas_e_estaveis() {
        let mut k = Keys::default();
        crate::ui::tests::fast(1).visit(&mut k);
        for key in [
            "memory.standby",
            "memory.modified",
            "disk.7.free",
            "gpu.0.temp",
            "cpu.uptime",
        ] {
            assert!(
                k.keys.iter().any(|x| x == key),
                "{key} ausente: {:?}",
                k.keys
            );
        }
        unique(&k.keys);
        let mut k = Keys::default();
        crate::ui::tests::slow().visit(&mut k);
        // As mesmas chaves do log de debug (o histórico do arquivo continua comparável).
        for key in ["disk.0.temp", "disk.0.health", "gpu.0.pcie_tx"] {
            assert!(
                k.keys.iter().any(|x| x == key),
                "{key} ausente: {:?}",
                k.keys
            );
        }
        unique(&k.keys);
        // The sources of the optional Processes columns, only while they are read.
        let columns = ["slow.procs.connections", "slow.procs.network"];
        assert!(!k.keys.iter().any(|x| columns.contains(&x.as_str())));
        let mut s = crate::ui::tests::slow();
        s.proc_conns = Some(Ok(()));
        s.proc_net = Some(crate::model::fail("x"));
        let mut k = Keys::default();
        s.visit(&mut k);
        for key in columns {
            assert!(k.keys.iter().any(|x| x == key), "{key}: {:?}", k.keys);
        }
        assert!(any_fail(|v| s.visit(v)));
    }

    #[test]
    fn fonte_inteira_em_falha_vira_a_chave_do_bloco() {
        let mut k = Keys::default();
        crate::model::Fast::failed("x").visit(&mut k);
        assert_eq!(
            k.keys,
            [
                "cpu",
                "cpu_sensors",
                "memory",
                "disks",
                "nics",
                "gpus",
                "power",
                "own"
            ]
        );
    }

    #[test]
    fn rodape_procura_falhas_sem_formatar_metricas() {
        struct Devices(usize, usize);
        impl Visitor for Devices {
            fn device(&mut self, _: &str, _: &str) {
                self.0 += 1;
            }
            fn metric(&mut self, _: Item<'_>) {
                self.1 += 1;
            }
        }
        let (f, s) = (crate::ui::tests::fast(1), crate::ui::tests::slow());
        let mut d = Devices(0, 0);
        f.visit(&mut d);
        s.visit(&mut d);
        let (_, n) = crate::alloc_count::allocations(|| {
            std::hint::black_box(any_fail(|v| f.visit(v)));
            std::hint::black_box(any_fail(|v| s.visit(v)));
        });
        // Só a estrutura: chave e título de cada dispositivo (o do disco monta os papéis; o da
        // GPU, as chaves das ventoinhas), sem montar o valor de nenhuma métrica (`d.1`).
        let limit = 5 * d.0;
        assert!(
            n <= limit,
            "o percurso das falhas alocou {n} vez(es) para {} dispositivos e {} métricas",
            d.0,
            d.1
        );
    }

    #[test]
    fn falha_so_conta_com_fail() {
        let mut f = crate::ui::tests::fast(1);
        let Ok(m) = &mut f.memory else { panic!() };
        assert!(!m.has_failure());
        m.standby = crate::model::neutral("not reported");
        assert!(!m.has_failure());
        m.modified = crate::model::fail("x");
        assert!(m.has_failure());
    }
}
