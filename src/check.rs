//! `wintop --check`: coleta de aquecimento, espera ~300 ms, coleta de novo (contadores de
//! taxa) e imprime o estado de cada métrica. Código de saída 1 se alguma métrica falhou.

use std::io::Write;
use std::time::Duration;

use crate::catalog::{Item, KeyPath, Shown, Visitor};
use crate::collect::{FastCollectors, RtssCollector, SlowCollectors};
use crate::model::{Metric, Missing, Slow};
use crate::win::printable;

const WARMUP: Duration = Duration::from_millis(300);

/// Uma linha do relatório (para o `--json`).
struct Entry {
    section: String,
    subject: String,
    /// Chave estável (`memory.standby`, `disk.3.free`), a mesma do log de debug.
    key: String,
    name: String,
    status: &'static str,
    value: String,
}

struct Report<W: Write> {
    ok: u32,
    neutral: u32,
    failed: u32,
    /// `--json`: nada é impresso durante a coleta; tudo sai num objeto no fim.
    json: bool,
    section: String,
    subject: String,
    /// Posição no percurso do catálogo (chave completa de cada métrica).
    path: KeyPath,
    entries: Vec<Entry>,
    out: W,
}

impl<W: Write> Report<W> {
    fn new(out: W, json: bool) -> Self {
        Self {
            ok: 0,
            neutral: 0,
            failed: 0,
            json,
            section: String::new(),
            subject: String::new(),
            path: KeyPath::default(),
            entries: Vec::new(),
            out,
        }
    }

    fn begin_section(&mut self, key: &str, title: &str) {
        if !self.json {
            let _ = writeln!(self.out, "\n{title}");
        }
        self.section = title.to_string();
        self.subject.clear();
        self.path.section(key);
    }

    /// Dispositivo das linhas seguintes (disco, placa, GPU, jogo).
    fn begin_device(&mut self, key: &str, text: &str) {
        let clean = printable(text);
        if !self.json {
            let _ = writeln!(self.out, "  {clean}");
        }
        self.subject = clean;
        self.path.device(key);
    }

    fn record(
        &mut self,
        key: &str,
        label: &str,
        tag: &'static str,
        status: &'static str,
        text: &str,
    ) {
        let clean = printable(text);
        let key = self.path.key(key);
        // Nomes e mensagens vêm de dispositivos e do sistema: sem controles no terminal.
        if self.json {
            self.entries.push(Entry {
                section: self.section.clone(),
                subject: self.subject.clone(),
                key,
                name: label.to_string(),
                status,
                value: clean,
            });
        } else {
            let indent = if self.path.in_device() { "  " } else { "" };
            let label = format!("{indent}{label}");
            let _ = writeln!(self.out, "  {tag}  {label:<34} {clean}");
        }
    }

    fn missing(&mut self, key: &str, label: &str, e: &Missing) {
        let (tag, status, text) = match e {
            Missing::Neutral(s) => {
                self.neutral += 1;
                ("N/A   ", "neutral", s.as_ref())
            }
            Missing::Fail(s) => {
                self.failed += 1;
                ("FAIL  ", "failed", s.as_ref())
            }
        };
        self.record(key, label, tag, status, text);
    }

    fn line<T>(&mut self, key: &str, label: &str, m: &Metric<T>, show: impl FnOnce(&T) -> String) {
        match m {
            Ok(v) => {
                self.ok += 1;
                let text = show(v);
                self.record(key, label, "OK    ", "ok", &text);
            }
            Err(e) => self.missing(key, label, e),
        }
    }

    /// O relatório inteiro num objeto JSON (uma linha).
    fn to_json(&self, elevated: bool, fast_ms: f64, slow_ms: f64) -> String {
        let metrics: Vec<String> = self
            .entries
            .iter()
            .map(|e| {
                format!(
                    r#"{{"section":{},"subject":{},"key":{},"name":{},"status":{},"value":{}}}"#,
                    json_str(&e.section),
                    json_str(&e.subject),
                    json_str(&e.key),
                    json_str(&e.name),
                    json_str(e.status),
                    json_str(&e.value)
                )
            })
            .collect();
        format!(
            r#"{{"version":{},"elevated":{elevated},"ok":{},"neutral":{},"failed":{},"fast_ms":{fast_ms:.1},"slow_ms":{slow_ms:.1},"metrics":[{}]}}"#,
            json_str(env!("CARGO_PKG_VERSION")),
            self.ok,
            self.neutral,
            self.failed,
            metrics.join(",")
        )
    }
}

/// O relatório percorre o catálogo de métricas (a mesma lista do rodapé e do log de debug).
impl<W: Write> Visitor for Report<W> {
    fn section(&mut self, key: &str, title: &str) {
        self.begin_section(key, title);
    }

    fn device(&mut self, key: &str, title: &str) {
        self.begin_device(key, title);
    }

    fn metric(&mut self, item: Item<'_>) {
        match item.value {
            Shown::Ok(show) => {
                self.ok += 1;
                self.record(item.key, item.label, "OK    ", "ok", &show());
            }
            Shown::Missing(e) => self.missing(item.key, item.label, e),
        }
    }
}

/// Texto JSON (aspas, barras e controles escapados).
fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str(r#"\""#),
            '\\' => out.push_str(r"\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!(r"\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn run(json: bool) -> i32 {
    let elevated = crate::win::is_elevated();
    if !json {
        println!(
            "wintop {} --check (elevated: {})",
            env!("CARGO_PKG_VERSION"),
            if elevated { "yes" } else { "no" }
        );
    }
    let nvml = crate::collect::shared_nvml();
    let mut fast = FastCollectors::new(nvml.clone());
    let mut slow = SlowCollectors::new(nvml);
    let _ = fast.collect();
    std::thread::sleep(WARMUP);
    let f = fast.collect();
    // Com as abas Processos e GPU "visíveis": prova também as fontes delas (com aquecimento).
    let s = slow
        .collect(
            &std::sync::atomic::AtomicBool::new(false),
            |d| {
                std::thread::sleep(d);
                false
            },
            crate::model::View {
                procs: true,
                gpu: true,
                conns: false,
                net: false,
                full_procs: true,
            },
            0,
        )
        .unwrap_or_else(|| Slow::failed("stopped"));
    // Sem iniciar o RTSS nem criar o pipe: o --check só diagnostica.
    // Só lê: o --check não cria nem grava o config.
    let cfg = crate::config::load_home(false);
    let fps = RtssCollector::new(false, false)
        .with_ignored(cfg.config.rtss_ignored.clone())
        .sample();

    let mut r = Report::new(std::io::stdout(), json);
    f.visit(&mut r);
    s.visit(&mut r);
    fps.visit(&mut r);
    r.begin_section("config", "Configuration");
    let path = crate::config::default_path().map_or_else(
        || "no AppData folder".to_string(),
        |p| p.display().to_string(),
    );
    if cfg.warnings.is_empty() {
        r.line("", "config.toml", &Ok(()), |()| {
            format!(
                "{path} (theme {}, interval {} ms, debug {})",
                cfg.config.prefs.theme,
                cfg.config.prefs.interval_ms,
                if cfg.config.prefs.debug { "on" } else { "off" }
            )
        });
    } else {
        for w in &cfg.warnings {
            r.missing("", "config.toml", &Missing::Fail(w.clone().into()));
        }
    }
    security_report(&mut r);
    let (fast_ms, slow_ms) = (f.took.as_secs_f64() * 1e3, s.took.as_secs_f64() * 1e3);
    if json {
        println!("{}", r.to_json(elevated, fast_ms, slow_ms));
    } else {
        println!("\nFast collection: {fast_ms:.1} ms; slow: {slow_ms:.1} ms");
        println!(
            "Result: {} OK, {} neutral, {} failed",
            r.ok, r.neutral, r.failed
        );
    }
    i32::from(r.failed > 0)
}

/// O que o wintop elevado executa ou carrega de outros programas, e a cópia instalada: nada
/// pode ser alterado sem elevação (a mesma regra aplicada antes de usar cada um).
fn security_report<W: Write>(r: &mut Report<W>) {
    r.begin_section("security", "Security (files run or loaded elevated)");
    let check = |p: Option<std::path::PathBuf>, missing: &'static str| -> Metric<String> {
        match p {
            None => crate::model::neutral(missing),
            Some(p) => crate::install::trusted_file(&p)
                .map(|()| format!("{} (protected)", p.display()))
                .or_else(crate::model::fail),
        }
    };
    let rtss = crate::collect::rtss_exe().filter(|p| p.is_file());
    r.line(
        "rtss",
        "RTSS.exe",
        &check(rtss, "RTSS not installed"),
        Clone::clone,
    );
    let pawn = crate::collect::pawnio_dll().filter(|p| p.is_file());
    r.line(
        "pawnio",
        "PawnIOLib.dll",
        &check(pawn, "PawnIO not installed"),
        Clone::clone,
    );
    let installed = crate::install::install_dir()
        .ok()
        .map(|d| d.join("wintop.exe"))
        .filter(|p| p.is_file());
    r.line(
        "installed",
        "Installed copy",
        &check(installed, "not installed (wintop --install)"),
        Clone::clone,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Counts, Cpu, Fast, Memory, Topology, fail, neutral};

    #[test]
    fn texto_json_escapado() {
        assert_eq!(json_str(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(json_str("x\ny\u{1}"), r#""x\u000ay\u0001""#);
        assert_eq!(json_str("°C ok"), "\"°C ok\"");
    }

    #[test]
    fn relatorio_trata_memoria_zero_e_freq_vazia() {
        let fast = Fast {
            cpu: Ok(Cpu {
                name: Ok("Test CPU".into()),
                topology: Ok(Topology {
                    sockets: 1,
                    cores: 4,
                    logical: 8,
                    l1: 256 << 10,
                    l2: 2 << 20,
                    l3: 16 << 20,
                }),
                base_mhz: Ok(3500),
                virtualization: Ok(true),
                usage: Ok(12.5),
                per_logical: Ok(vec![]),
                kernel: Ok(2.0),
                kernel_per_logical: Ok(vec![]),
                freq_mhz: Ok(3500.0),
                freq_per_logical: Ok(vec![]),
                counts: Ok(Counts {
                    processes: 10,
                    threads: 20,
                    handles: 30,
                }),
                uptime: Duration::from_secs(65),
            }),
            cpu_sensors: neutral("no PawnIO"),
            memory: Ok(Memory {
                used: Ok(0),
                total: Ok(0),
                commit: Ok((0, 0)),
                commit_peak: Ok(0),
                compressed: Ok(crate::model::CompressedMemory::default()),
                cached: Ok(0),
                modified: Ok(0),
                standby: Ok(0),
                paged_pool: Ok(0),
                nonpaged_pool: Ok(0),
                pagefile_usage: Ok((0, 0)),
                paging: Ok((0.0, 0.0)),
                hardware: Ok(crate::model::MemoryHardware {
                    kind: "DDR4",
                    speed_mt: Some(3600),
                    slots_used: 4,
                    slots_total: 4,
                    form_factor: Some("DIMM"),
                }),
                hardware_reserved: Ok(0),
                bad_pages: Ok(0),
            }),
            disks: fail("pdh error"),
            nics: Ok(vec![]),
            gpus: Ok(vec![]),
            battery: Ok(None),
            own: fail("own err"),
            took: Duration::from_millis(5),
        };
        let mut r = Report::new(Vec::<u8>::new(), false);
        fast.visit(&mut r);
        let text = String::from_utf8(r.out).expect("utf8");
        assert!(text.contains("0 logical"), "{text}");
        assert!(!text.contains("NaN") && !text.contains("inf"), "{text}");
        assert!(r.entries.is_empty(), "modo texto não acumula entries JSON");
        assert_eq!(r.failed, 2);
        assert_eq!(r.neutral, 1);

        // Mesmo relatório em JSON preenche `entries` sem escrever texto.
        let mut jr = Report::new(Vec::<u8>::new(), true);
        fast.visit(&mut jr);
        assert!(jr.out.is_empty());
        let json = jr.to_json(true, 5.0, 1.0);
        assert!(json.contains(r#""elevated":true"#), "{json}");
        assert!(
            json.contains(
                r#""key":"cpu.freq_per_logical","name":"Speed per logical","status":"ok","value":"0 logical""#
            ),
            "{json}"
        );
        assert!(
            json.contains(
                r#""section":"Disks","subject":"","key":"disks","name":"collector","status":"failed""#
            ),
            "{json}"
        );
    }
}
