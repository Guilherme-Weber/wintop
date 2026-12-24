//! Log de diagnóstico opcional (`debug = true` no `config.toml`).
//!
//! Desligado por padrão (zero custo: só uma leitura atômica). Quando ligado, registra em
//! `wintop-debug.log` (na pasta do `config.toml`: `%APPDATA%\wintop\` ou na pasta portátil)
//! todas as falhas:
//! - transições de estado das métricas (`OK/neutral -> FAIL`, mudança de causa e recuperação);
//! - falhas transitórias ou suprimidas (recusas do SMART dentro da tolerância, NaN no PDH da
//!   CPU, pânicos isolados por `catch_unwind`, erros silenciosos do atualizador, avisos do
//!   config).
//!
//! Toda escrita passa pelo `userfile` (o wintop roda elevado e a pasta é do usuário: sem seguir
//! links, sem hardlinks, caminho final conferido) e rotaciona o arquivo ao atingir `MAX_LOG_BYTES`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::catalog::{Item, KeyPath, Visitor};
use crate::model::{Fast, Fps, Missing, Reason, Slow};

pub const LOG_FILE: &str = "wintop-debug.log";
const LOG_BACKUP: &str = "wintop-debug.log.1";
/// Teto por arquivo (2 MB; mantém no máximo o atual + `.1` = ~4 MB).
const MAX_LOG_BYTES: u64 = 2 << 20;
/// Mesma mensagem direta em `debug::log` não repete dentro desta janela.
const LOG_COOLDOWN: Duration = Duration::from_secs(30);
/// Teto de linhas diretas por minuto (evita tempestade de I/O se um driver oscilar).
const MAX_DIRECT_PER_MIN: u32 = 120;
const MAX_RECENT_KEYS: usize = 256;

static ENABLED: AtomicBool = AtomicBool::new(false);

struct DirectLimit {
    /// `(source, message)` → `(último registro, repetições suprimidas desde então)`.
    recent: HashMap<(String, String), (Instant, u32)>,
    window_start: Instant,
    window_count: u32,
    window_suppressed: u32,
}

impl DirectLimit {
    fn new(now: Instant) -> Self {
        Self {
            recent: HashMap::new(),
            window_start: now,
            window_count: 0,
            window_suppressed: 0,
        }
    }
}

/// Núcleo puro do log de diagnóstico (deduplicação de métricas, cooldown e teto por minuto),
/// sem dependência de globals ou `Instant::now()`.
struct Logger {
    /// Última falha registrada por chave de métrica (deduplicação: só registra mudanças e
    /// recuperações, sem repetir a mesma linha a cada segundo).
    active: HashMap<String, Reason>,
    /// Proteção contra tempestade de eventos em `debug::log(...)`.
    direct: DirectLimit,
}

impl Logger {
    fn new(now: Instant) -> Self {
        Self {
            active: HashMap::new(),
            direct: DirectLimit::new(now),
        }
    }

    fn reset(&mut self, now: Instant) {
        self.active.clear();
        self.direct = DirectLimit::new(now);
    }

    fn record_event(
        &mut self,
        source: &str,
        message: &str,
        now: Instant,
        ts: &str,
    ) -> Option<String> {
        let mut prefix = String::new();
        if now.duration_since(self.direct.window_start) >= Duration::from_secs(60) {
            if self.direct.window_suppressed > 0 {
                prefix = format!(
                    "[{ts}] [info] suppressed {} excess debug log events in the last minute\r\n",
                    self.direct.window_suppressed
                );
            }
            self.direct.window_start = now;
            self.direct.window_count = 0;
            self.direct.window_suppressed = 0;
            self.direct
                .recent
                .retain(|_, (at, _)| now.duration_since(*at) < LOG_COOLDOWN * 2);
        }
        let key = (source.to_string(), message.to_string());
        let repeated_note = if let Some((at, sup)) = self.direct.recent.get_mut(&key) {
            if now.duration_since(*at) < LOG_COOLDOWN {
                *sup = sup.saturating_add(1);
                return None;
            }
            let prev = std::mem::take(sup);
            *at = now;
            (prev > 0).then(|| format!(" (repeated {prev}x while suppressed)"))
        } else {
            if self.direct.recent.len() >= MAX_RECENT_KEYS {
                self.direct
                    .recent
                    .retain(|_, (at, _)| now.duration_since(*at) < LOG_COOLDOWN);
            }
            if self.direct.recent.len() < MAX_RECENT_KEYS {
                self.direct.recent.insert(key, (now, 0));
            }
            None
        };
        if self.direct.window_count >= MAX_DIRECT_PER_MIN {
            self.direct.window_suppressed = self.direct.window_suppressed.saturating_add(1);
            return None;
        }
        self.direct.window_count += 1;
        let suffix = repeated_note.as_deref().unwrap_or("");
        prefix.push_str(&format!(
            "[{ts}] [{}] {}{suffix}\r\n",
            clean(source),
            clean(message)
        ));
        Some(prefix)
    }

    fn record_snapshot(
        &mut self,
        visit: impl FnOnce(&mut dyn Visitor),
        ts: &str,
    ) -> Option<String> {
        let mut b = Batch::new(&mut self.active, ts);
        visit(&mut b);
        (!b.buf.is_empty()).then_some(b.buf)
    }
}

fn state() -> &'static Mutex<Logger> {
    static S: OnceLock<Mutex<Logger>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Logger::new(Instant::now())))
}

/// Serializa apenas o append no arquivo (fora do mutex de `Logger`), evitando contention nas
/// coletas quando o modo debug grava em disco e impedindo violação de compartilhamento entre
/// threads gravando ao mesmo tempo.
fn io_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Caminho do arquivo de log (`%APPDATA%\wintop\wintop-debug.log` ou ao lado do exe portátil).
pub fn log_path() -> Option<PathBuf> {
    crate::config::default_path().and_then(|p| p.parent().map(|d| d.join(LOG_FILE)))
}

/// Liga ou desliga o modo debug (na partida ou na recarga ao vivo do `config.toml`).
pub fn set_enabled(on: bool) {
    let prev = ENABLED.swap(on, Ordering::Relaxed);
    if on == prev {
        return;
    }
    state()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .reset(Instant::now());
    if on {
        let where_ = log_path().map_or_else(|| LOG_FILE.to_string(), |p| p.display().to_string());
        write_line(
            "info",
            &format!(
                "debug logging enabled (wintop {}, file: {where_})",
                env!("CARGO_PKG_VERSION")
            ),
        );
    } else {
        write_line("info", "debug logging disabled");
    }
}

/// `log(source, &format!(...))` that formats only when debug mode is on (collector hot paths
/// pay nothing with `debug = false`).
macro_rules! debug_log {
    ($source:expr, $($arg:tt)+) => {
        if $crate::debug::is_enabled() {
            $crate::debug::log($source, &format!($($arg)+));
        }
    };
}
pub(crate) use debug_log;

/// Registra um evento avulso (falha transitória, aviso, pânico) se o modo debug estiver ligado,
/// com deduplicação por `(source, message)` (30 s) e teto por minuto para evitar tempestade de I/O.
pub fn log(source: &str, message: &str) {
    if !is_enabled() {
        return;
    }
    let payload = {
        let mut st = state().lock().unwrap_or_else(PoisonError::into_inner);
        st.record_event(source, message, Instant::now(), &timestamp())
    };
    if let Some(payload) = payload {
        write_raw(payload.as_bytes());
    }
}

fn timestamp() -> String {
    let t = crate::win::local_time();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

fn clean(s: &str) -> String {
    let one_line = s.replace(['\r', '\n'], " ");
    crate::win::printable(&one_line)
}

fn write_line(source: &str, message: &str) {
    let line = format!(
        "[{}] [{}] {}\r\n",
        timestamp(),
        clean(source),
        clean(message)
    );
    write_raw(line.as_bytes());
}

fn write_raw(bytes: &[u8]) {
    let _io = io_lock().lock().unwrap_or_else(PoisonError::into_inner);
    if let Ok(Some(dir)) = crate::config::open_home_dir(true) {
        let _ = dir.append_rotating(LOG_FILE, LOG_BACKUP, MAX_LOG_BYTES, bytes);
    }
}

/// Coleta linhas a gravar numa única passagem sobre um snapshot (evita abrir o arquivo para cada
/// campo individual).
struct Batch<'a> {
    active: &'a mut HashMap<String, Reason>,
    buf: String,
    ts: &'a str,
    /// Posição no percurso do catálogo (chave completa de cada métrica).
    path: KeyPath,
}

impl<'a> Batch<'a> {
    fn new(active: &'a mut HashMap<String, Reason>, ts: &'a str) -> Self {
        Self {
            active,
            buf: String::new(),
            ts,
            path: KeyPath::default(),
        }
    }

    fn status(&mut self, key: &str, err: Option<&Missing>) {
        match err {
            Some(Missing::Fail(cause)) => {
                if self.active.get(key).is_none_or(|old| old != cause) {
                    self.active.insert(key.to_string(), cause.clone());
                    self.buf.push_str(&format!(
                        "[{}] [error] {}: {}\r\n",
                        self.ts,
                        clean(key),
                        clean(cause)
                    ));
                }
            }
            None | Some(Missing::Neutral(_)) => {
                if let Some(old) = self.active.remove(key) {
                    self.buf.push_str(&format!(
                        "[{}] [recovered] {} (was: {})\r\n",
                        self.ts,
                        clean(key),
                        clean(&old)
                    ));
                }
            }
        }
    }
}

/// Chave do log: `<dispositivo ou bloco>.<métrica>` (`disk.3.free`); a fonte inteira, só o bloco.
impl Visitor for Batch<'_> {
    fn section(&mut self, key: &str, _: &str) {
        self.path.section(key);
    }

    fn device(&mut self, key: &str, _: &str) {
        self.path.device(key);
    }

    fn metric(&mut self, item: Item<'_>) {
        let err = item.err();
        // No failure now and none to recover from: nothing to write, so no key to build.
        if self.active.is_empty() && !matches!(err, Some(Missing::Fail(_))) {
            return;
        }
        let key = self.path.key(item.key);
        self.status(&key, err);
    }
}

fn log_visit(visit: impl FnOnce(&mut dyn Visitor)) {
    if !is_enabled() {
        return;
    }
    let out = {
        let mut st = state().lock().unwrap_or_else(PoisonError::into_inner);
        st.record_snapshot(visit, &timestamp())
    };
    if let Some(out) = out {
        write_raw(out.as_bytes());
    }
}

/// Registra falhas novas, alteradas ou recuperadas de uma coleta rápida.
pub fn log_fast(f: &Fast) {
    log_visit(|v| f.visit(v));
}

/// Registra falhas novas, alteradas ou recuperadas de uma coleta lenta.
pub fn log_slow(s: &Slow) {
    log_visit(|v| s.visit(v));
}

/// Registra falhas novas, alteradas ou recuperadas do RTSS / ETW / jogo.
pub fn log_fps(f: &Fps) {
    log_visit(|v| f.visit(v));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DiskTemp, fail, neutral};

    #[test]
    fn registra_transicoes_e_recuperacoes_sem_repetir() {
        let t0 = Instant::now();
        let ts = "2026-12-04 10:00:00.000";
        let mut l = Logger::new(t0);

        let slow_err = Slow {
            gpus: Ok(vec![]),
            disk_temps: Ok(vec![DiskTemp {
                number: 0,
                model: Some("Netac".into()),
                celsius: fail("SMART: IOCTL 0x2D1100: error 0x1F"),
                source: "",
                health: neutral("not reported"),
                space: None,
            }]),
            procs: None,
            game_ram: None,
            proc_conns: None,
            proc_net: None,
            took: Duration::ZERO,
        };
        let first = l
            .record_snapshot(|v| slow_err.visit(v), ts)
            .expect("primeira falha");
        assert!(first.contains("[error] disk.0.temp: SMART: IOCTL 0x2D1100: error 0x1F"));
        assert!(l.record_snapshot(|v| slow_err.visit(v), ts).is_none());

        // Mudança de causa registra novo erro; recuperação registra `[recovered]`.
        let slow_err2 = Slow {
            disk_temps: Ok(vec![DiskTemp {
                number: 0,
                model: Some("Netac".into()),
                celsius: fail("timeout"),
                source: "",
                health: neutral("not reported"),
                space: None,
            }]),
            ..slow_err.clone()
        };
        let changed = l
            .record_snapshot(|v| slow_err2.visit(v), ts)
            .expect("nova causa");
        assert!(changed.contains("[error] disk.0.temp: timeout"));

        let slow_ok = Slow {
            disk_temps: Ok(vec![DiskTemp {
                number: 0,
                model: Some("Netac".into()),
                celsius: Ok(38),
                source: "SMART 194",
                health: Ok(false),
                space: None,
            }]),
            ..slow_err
        };
        let rec = l
            .record_snapshot(|v| slow_ok.visit(v), ts)
            .expect("recuperado");
        assert!(rec.contains("[recovered] disk.0.temp (was: timeout)"));
        assert!(l.record_snapshot(|v| slow_ok.visit(v), ts).is_none());
    }

    #[test]
    fn cooldown_teto_por_minuto_e_limite_de_chaves_diretas() {
        let t0 = Instant::now();
        let ts = "2026-12-04 10:00:00.000";
        let mut l = Logger::new(t0);

        // Cooldown e "(repeated Nx while suppressed)".
        let first = l
            .record_event("smart", "disk 0 failed\nwith newline", t0, ts)
            .expect("1o evento");
        assert_eq!(
            first,
            "[2026-12-04 10:00:00.000] [smart] disk 0 failed with newline\r\n"
        );
        assert!(
            l.record_event(
                "smart",
                "disk 0 failed\nwith newline",
                t0 + Duration::from_secs(10),
                ts
            )
            .is_none()
        );
        assert!(
            l.record_event(
                "smart",
                "disk 0 failed\nwith newline",
                t0 + Duration::from_secs(20),
                ts
            )
            .is_none()
        );
        let after = l
            .record_event(
                "smart",
                "disk 0 failed\nwith newline",
                t0 + LOG_COOLDOWN,
                ts,
            )
            .expect("após cooldown");
        assert!(after.contains(" (repeated 2x while suppressed)"), "{after}");

        // Teto de 120 eventos por minuto e resumo na virada da janela.
        let mut l2 = Logger::new(t0);
        for i in 0..MAX_DIRECT_PER_MIN {
            assert!(
                l2.record_event("src", &format!("msg {i}"), t0, ts)
                    .is_some()
            );
        }
        assert!(l2.record_event("src", "extra 1", t0, ts).is_none());
        assert!(l2.record_event("src", "extra 2", t0, ts).is_none());
        let next_win = l2
            .record_event("src", "after min", t0 + Duration::from_secs(60), ts)
            .expect("nova janela");
        assert!(
            next_win.contains("suppressed 2 excess debug log events in the last minute"),
            "{next_win}"
        );
        assert!(next_win.contains("[src] after min"), "{next_win}");

        // Limite de chaves recentes (MAX_RECENT_KEYS) com limpeza quando o cooldown expira.
        let mut l3 = Logger::new(t0);
        for i in 0..MAX_RECENT_KEYS {
            let _ = l3.record_event("k", &format!("{i}"), t0, ts);
        }
        // Dentro do cooldown: tabela cheia não aceita chave nova para tracking.
        assert_eq!(l3.direct.recent.len(), MAX_RECENT_KEYS);
        let _ = l3.record_event("k", "overflow", t0 + Duration::from_secs(1), ts);
        assert_eq!(l3.direct.recent.len(), MAX_RECENT_KEYS);
        // Após cooldown: entrada nova expulsa as antigas e passa a ser rastreada.
        let _ = l3.record_event("k", "fresh", t0 + LOG_COOLDOWN, ts);
        assert_eq!(l3.direct.recent.len(), 1);
    }
}
