//! Terminal interface (ratatui + crossterm).
//!
//! Redraws only on new data, a key or a resize, and skips drawing while the window is minimized.
//! `try_init` turns on raw mode and the alternate screen and installs a panic hook that restores
//! the terminal; each frame goes to the console in a single write (`FrameWriter`).

pub mod glyphs;
pub mod sixel;
pub mod theme;
mod view;
mod widgets;

#[cfg(test)]
pub(crate) mod tests;

use std::cell::RefCell;
use std::io::{IsTerminal, Write};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, Event};

use crate::engine::{Engine, Seen};

/// Como a interface terminou.
#[derive(Debug)]
pub enum Outcome {
    Quit,
    /// Atualização aplicada: reabrir o exe novo.
    Restart(crate::install::PendingRestart),
}

/// Consulta de versão nova em andamento (`update::spawn_check`) e o modo da cópia em uso.
pub struct UpdateCtx {
    pub rx: Receiver<String>,
    pub mode: crate::install::Mode,
}

type PanicHook = Arc<dyn Fn(&std::panic::PanicHookInfo<'_>) + Sync + Send + 'static>;

/// Bytes of the UI frame being built: synchronized-update markers, `ratatui`'s diff and the
/// Sixel overlay, written to the console in one call by `emit_frame`.
type FrameBuf = Rc<RefCell<Vec<u8>>>;

/// Initial capacity of the frame buffer (a full Sixel frame of the Overview fits).
const FRAME_CAPACITY: usize = 64 * 1024;

/// `ratatui`'s writer: appends to the frame buffer, and its `flush` (called by `ratatui` and
/// `crossterm` after each command) does nothing, so the console host parses one write per frame
/// instead of one per escape sequence (`Stdout` is a 1 KiB `LineWriter`).
struct FrameWriter(FrameBuf);

impl Write for FrameWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for FrameWriter {
    /// Writes what `ratatui` queued after the last frame (showing the cursor when the terminal is
    /// dropped). Not during a panic: the panic hook already left the alternate screen, and a
    /// half-built frame would land on the user's screen.
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = emit_frame(&self.0);
        }
    }
}

/// Writes the frame buffer to stdout with one write and one flush, and empties it.
fn emit_frame(buf: &FrameBuf) -> std::io::Result<()> {
    let mut buf = buf.borrow_mut();
    if buf.is_empty() {
        return Ok(());
    }
    let mut out = std::io::stdout().lock();
    let r = out.write_all(&buf).and_then(|()| out.flush());
    buf.clear();
    r
}

type UiTerminal = ratatui::Terminal<ratatui::backend::CrosstermBackend<FrameWriter>>;

/// `ratatui::try_init` with the frame buffer as the writer: the same panic hook (restores the
/// terminal), raw mode and alternate screen.
fn try_init(frame: &FrameBuf) -> std::io::Result<UiTerminal> {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        ratatui::restore();
        hook(info);
    }));
    ratatui::crossterm::terminal::enable_raw_mode()?;
    ratatui::crossterm::execute!(
        std::io::stdout(),
        ratatui::crossterm::terminal::EnterAlternateScreen
    )?;
    ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(FrameWriter(
        Rc::clone(frame),
    )))
}

/// Restaura o panic hook original ao sair de `ui::run` (inclusive se `try_init` falhar).
struct PanicHookGuard(Option<PanicHook>);

impl Drop for PanicHookGuard {
    fn drop(&mut self) {
        if let Some(orig) = self.0.take() {
            std::panic::set_hook(Box::new(move |info| orig(info)));
        }
    }
}

/// Roda até `q`, Ctrl+C ou `stop` (Ctrl+Break / fechar a janela, pelo handler do console).
/// `start` inicia o motor depois do terminal e do panic hook (um pânico precoce de coletor não
/// desfaz o terminal); o motor é parado antes de o terminal ser restaurado.
pub fn run(
    start: impl FnOnce() -> Result<Engine, String>,
    stop: &AtomicBool,
    mut cfg: crate::config::Store,
    updates: Option<&UpdateCtx>,
) -> std::io::Result<Outcome> {
    if stop.load(Ordering::Relaxed) {
        return Ok(Outcome::Quit);
    }
    let (symbols, why) = glyphs::prepare(cfg.config().prefs.graph_symbols);
    let auto_glyphs = if cfg.config().prefs.graph_symbols == glyphs::Symbols::Auto {
        symbols
    } else {
        glyphs::Glyphs::Braille
    };
    glyphs::set(symbols);
    crate::debug::debug_log!("ui", "graph symbols: {why}");
    // Harden our own portable Windows Terminal window (remove title-bar Settings menu item) and
    // apply `start_maximized` before entering the alternate screen.
    let wt_host = crate::terminal::portable_host();
    let _host_icon = wt_host.and_then(|host| {
        let locked = host.harden();
        let icon = host.apply_app_icon();
        let taskbar = crate::install::relaunch_command().is_some_and(|cmd| {
            let exe = std::env::current_exe().unwrap_or_default();
            host.set_taskbar_identity(&cmd, &format!("{},0", exe.display()))
        });
        // A pin of the bare terminal (made before wintop set its identity, or by an older
        // version) fails to start wintop: fix it in place, off the UI thread.
        let _ = std::thread::Builder::new()
            .name("taskbar-pins".into())
            .spawn(|| {
                let r = crate::install::repair_taskbar_pins();
                crate::debug::debug_log!("ui", "taskbar pins repaired: {r:?}");
            });
        crate::debug::debug_log!(
            "ui",
            "portable WT host pid={} hardened={locked} icon={} taskbar={taskbar}",
            host.pid,
            icon.is_some()
        );
        icon
    });
    // The remembered monitor and position first, so `start_maximized` maximizes there.
    if let (Some(host), Some(rect)) = (wt_host, cfg.config().window_rect)
        && cfg.config().remember_window
    {
        host.place(rect);
    }
    if cfg.config().prefs.start_maximized {
        if let Some(host) = wt_host {
            host.maximize();
        } else {
            crate::win::maximize_classic_console();
        }
    }
    let is_tty = std::io::stdout().is_terminal();
    let caps = if is_tty {
        let probed = crate::terminal::caps::probe();
        crate::debug::debug_log!("ui", "terminal caps: {}", probed.summary());
        probed
    } else {
        crate::terminal::caps::TerminalCaps::default()
    };
    theme::set_terminal_bg_light(caps.bg_is_light());
    if cfg.config().prefs.theme == theme::AUTO {
        theme::set(theme::build_with_no_color(
            theme::AUTO,
            &cfg.config().colors,
            theme::no_color(),
        ));
    }
    // Guarda o hook original para restaurá-lo na saída normal (sem empilhar wrappers).
    let orig_hook: PanicHook = Arc::from(std::panic::take_hook());
    let orig_for_ratatui = Arc::clone(&orig_hook);
    std::panic::set_hook(Box::new(move |info| orig_for_ratatui(info)));
    let _hook_guard = PanicHookGuard(Some(orig_hook));
    // From here on, every way out of this function undoes what was changed on the terminal (before
    // the original panic hook comes back: locals drop in reverse order).
    let _session = TerminalSession { is_tty };
    crate::terminal::vt::set_terminal_bg(theme::th().bg_rgb());
    if is_tty {
        use std::io::Write;
        let mut out = std::io::stdout();
        // Salva o título anterior na pilha xterm (CSI 22;0 t) antes de trocar para "wintop".
        let _ = out.write_all(b"\x1b[22;0t");
        let _ = ratatui::crossterm::execute!(out, ratatui::crossterm::terminal::SetTitle("wintop"));
    }

    let frame: FrameBuf = Rc::new(RefCell::new(Vec::with_capacity(FRAME_CAPACITY)));
    let mut terminal = try_init(&frame)?;
    // The ratatui hook restores the terminal on any panic, including the ones the collectors
    // already catch (catch_unwind) and show as failures: the TUI would then keep drawing on an
    // undone terminal. Only a panic on the UI thread restores the terminal; the others go to
    // the debug log.
    let ratatui_hook = std::panic::take_hook();
    let ui_thread = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == ui_thread {
            undo_terminal_modes();
            // The cursor `ratatui` hid: its writer drops pending bytes during a panic.
            let _ =
                ratatui::crossterm::execute!(std::io::stdout(), ratatui::crossterm::cursor::Show);
            ratatui_hook(info);
            restore_title(is_tty);
        } else {
            crate::debug::debug_log!("panic", "{info}");
        }
    }));
    set_paste(true);
    set_mouse(cfg.config().prefs.mouse);
    // Declared after the session: on the way out the threads stop (handles closed, PawnIO and NVML
    // released) before the terminal is restored.
    let engine = start().map_err(std::io::Error::other)?;
    event_loop(
        (&mut terminal, &frame),
        &engine,
        stop,
        &mut cfg,
        updates,
        auto_glyphs,
        (caps, wt_host),
    )
}

static MOUSE_ON: AtomicBool = AtomicBool::new(false);
static PASTE_ON: AtomicBool = AtomicBool::new(false);

/// Turns off everything wintop switches on in the terminal besides the screen itself (each one
/// writes only if it is on).
fn undo_terminal_modes() {
    crate::terminal::vt::clear_taskbar_progress();
    crate::terminal::vt::reset_terminal_bg();
    set_mouse(false);
    set_paste(false);
}

/// Gives the terminal back as it was when `ui::run` returns, whatever the way out. A panic on the
/// UI thread is undone by the panic hook instead, before the message is printed.
struct TerminalSession {
    is_tty: bool,
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            undo_terminal_modes();
            ratatui::restore();
            restore_title(self.is_tty);
        }
    }
}

fn restore_title(is_tty: bool) {
    if is_tty {
        use std::io::Write;
        let mut out = std::io::stdout();
        let _ = out.write_all(b"\x1b[23;0t");
        let _ = out.flush();
    }
}

/// Liga ou desliga a captura do mouse no terminal (só envia escape quando o estado muda; sempre
/// desligada ao sair, inclusive num pânico, para não prender a seleção de texto).
fn set_mouse(on: bool) {
    use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture};
    use ratatui::crossterm::execute;
    if MOUSE_ON.swap(on, Ordering::Relaxed) == on {
        return;
    }
    let mut out = std::io::stdout();
    let _ = if on {
        execute!(out, EnableMouseCapture)
    } else {
        execute!(out, DisableMouseCapture)
    };
}

/// Liga ou desliga bracketed paste (evita que texto colado dispare atalhos como `q` ou `del`).
fn set_paste(on: bool) {
    use ratatui::crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
    use ratatui::crossterm::execute;
    if PASTE_ON.swap(on, Ordering::Relaxed) == on {
        return;
    }
    let mut out = std::io::stdout();
    let _ = if on {
        execute!(out, EnableBracketedPaste)
    } else {
        execute!(out, DisableBracketedPaste)
    };
}

/// Waits up to `timeout` for a terminal event, on the handle opened once when there is one.
fn wait_input(
    console_in: Option<&crate::win::ConsoleInput>,
    timeout: Duration,
) -> std::io::Result<bool> {
    match console_in {
        Some(c) if !c.wait(timeout) => Ok(false),
        Some(_) => event::poll(Duration::ZERO),
        None => event::poll(timeout),
    }
}

/// Espera por tecla: metade do intervalo (entre 25 e 100 ms), para não perder coletas.
fn poll_timeout(interval_ms: u64) -> Duration {
    Duration::from_millis((interval_ms / 2).clamp(25, 100))
}

fn handle_store_event(
    ev: crate::config::StoreEvent,
    cfg: &crate::config::Store,
    st: &mut view::State,
) {
    match ev {
        crate::config::StoreEvent::Saved => {
            st.notice = cfg.warnings().first().cloned();
        }
        crate::config::StoreEvent::SaveFailed(e) => {
            crate::debug::debug_log!("config", "save failed: {e}");
            st.notice = Some(e);
        }
        crate::config::StoreEvent::Reloaded => {}
    }
}

struct LoopRuntime<'a> {
    engine: &'a Engine,
    cfg: &'a mut crate::config::Store,
    jobs_tx: &'a Sender<BgJob>,
    updates: Option<&'a UpdateCtx>,
    applying: &'a mut Option<crate::update::ApplyHandle>,
    no_color: bool,
    auto_glyphs: glyphs::Glyphs,
}

impl LoopRuntime<'_> {
    fn execute(&mut self, effect: view::Effect, st: &mut view::State) -> Option<Outcome> {
        use view::Effect;
        match effect {
            Effect::Quit => return Some(Outcome::Quit),
            Effect::SetInterval(ms) => {
                st.prefs.interval_ms = self.engine.set_interval_ms(ms);
            }
            Effect::SetView(v) => self.engine.set_view(v),
            Effect::SetTheme {
                name,
                colors,
                honor_no_color,
            } => {
                if !honor_no_color && self.no_color {
                    // O usuário pediu troca explícita (`t`): libera cores no crossterm mesmo com NO_COLOR.
                    ratatui::crossterm::style::force_color_output(true);
                }
                let forced_mono = honor_no_color && self.no_color;
                let t = theme::build_with_no_color(&name, &colors, forced_mono);
                theme::set(t);
                crate::terminal::vt::set_terminal_bg(t.bg_rgb());
            }
            Effect::SetMouse(on) => set_mouse(on),
            Effect::SetDebug(on) => crate::debug::set_enabled(on),
            Effect::SetLanguage(lang) => crate::i18n::set(lang),
            Effect::SetGraphSymbols(pref) => {
                glyphs::set(glyphs::resolve_live(pref, self.auto_glyphs));
            }
            Effect::SetRtssIgnored(list) => self.engine.set_rtss_ignored(list),
            Effect::LogConfigWarnings(warnings) => {
                for w in warnings {
                    crate::debug::log("config", &w);
                }
            }
            Effect::SaveConfig => {
                let mut c = self.cfg.config().clone();
                c.prefs.clone_from(&st.prefs);
                if let Some(ev) = self.cfg.save(&c) {
                    handle_store_event(ev, self.cfg, st);
                }
            }
            Effect::OpenConfigFolder => {
                let tx = self.jobs_tx.clone();
                let spawned = std::thread::Builder::new()
                    .name("open-config".into())
                    .spawn(move || {
                        let (text, err) =
                            match std::panic::catch_unwind(crate::config::open_config_folder) {
                                Ok(Ok(())) => ("config folder opened".into(), false),
                                Ok(Err(e)) => (e, true),
                                Err(_) => ("location opener panicked".into(), true),
                            };
                        let _ = tx.send(BgJob::Toast { text, err });
                    });
                if let Err(e) = spawned {
                    st.show_toast(format!("Explorer: {e}"), true, Instant::now());
                }
            }
            Effect::EndProcess { pid, name, create } => {
                let r = crate::collect::procs::end_process(pid, &name, create);
                let (msg, err) = match r {
                    Ok(()) => (format!("ended {name} (PID {pid})"), false),
                    Err(e) => (e, true),
                };
                st.show_toast(msg, err, Instant::now());
            }
            Effect::OpenAffinity { targets, has_smt } => {
                if let Some(root) = targets.first() {
                    match crate::collect::proc_ctl::read_affinity(root) {
                        Ok(info) => {
                            st.modal = view::Modal::Affinity(view::AffinityUi::new(
                                targets, info, has_smt,
                            ));
                        }
                        Err(e) => st.show_toast(e, true, Instant::now()),
                    }
                }
            }
            Effect::ApplyAffinity {
                targets,
                mask,
                selected_cpus,
                total_cpus,
            } => {
                let outcome = crate::collect::proc_ctl::apply_affinity(&targets, mask);
                let single = (targets.len() == 1)
                    .then(|| targets.first().map(|t| (t.name.as_str(), t.pid)))
                    .flatten();
                let detail = format!("{selected_cpus}/{total_cpus} threads");
                let (msg, err) = outcome.toast("affinity updated", &detail, single);
                st.show_toast(msg, err, Instant::now());
            }
            Effect::OpenPriority { targets } => {
                if let Some(root) = targets.first() {
                    match crate::collect::proc_ctl::read_priority(root) {
                        Ok(cur) => {
                            st.modal = view::Modal::Priority(view::PriorityUi::new(targets, cur));
                        }
                        Err(e) => st.show_toast(e, true, Instant::now()),
                    }
                }
            }
            Effect::OpenLocation(target) => {
                let tx = self.jobs_tx.clone();
                // Short on-demand thread: `Path::exists()` and Explorer spawn must not block the UI
                // loop if the executable lives on a sleeping HDD or slow removable drive.
                let spawned = std::thread::Builder::new()
                    .name("open-location".into())
                    .spawn(move || {
                        let (text, err) =
                            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                crate::collect::proc_path::open_location(&target)
                            })) {
                                Ok(Ok(_)) => (format!("location opened: {}", target.name), false),
                                Ok(Err(e)) => (e, true),
                                Err(_) => ("location opener panicked".into(), true),
                            };
                        let _ = tx.send(BgJob::Toast { text, err });
                    });
                if let Err(e) = spawned {
                    st.show_toast(format!("Explorer: {e}"), true, Instant::now());
                }
            }
            Effect::ReadProcPath(target) => {
                let tx = self.jobs_tx.clone();
                let job_target = target.clone();
                let spawned =
                    std::thread::Builder::new()
                        .name("proc-path".into())
                        .spawn(move || {
                            let path =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    crate::collect::proc_path::image_path_of(&job_target)
                                }))
                                .unwrap_or_else(|_| Err("location opener panicked".into()));
                            let started_at = crate::win::format_filetime_local(job_target.create);
                            let now_ft = crate::win::now_filetime();
                            let elapsed_secs = (job_target.create > 0
                                && now_ft >= job_target.create)
                                .then(|| (now_ft - job_target.create) / 10_000_000);
                            let _ = tx.send(BgJob::ProcPath {
                                target: job_target,
                                path,
                                started_at,
                                elapsed_secs,
                            });
                        });
                if let Err(e) = spawned {
                    st.finish_proc_path(&target, Err(e.to_string()), None, None);
                }
            }
            Effect::ReadProcConns(target) => {
                let tx = self.jobs_tx.clone();
                let job_target = target.clone();
                let spawned =
                    std::thread::Builder::new()
                        .name("proc-net".into())
                        .spawn(move || {
                            let conns =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    crate::collect::proc_net::connections_for_pid(job_target.pid)
                                }))
                                .unwrap_or_else(|_| Err("socket table reader panicked".into()));
                            let _ = tx.send(BgJob::ProcConns {
                                target: job_target,
                                conns,
                            });
                        });
                if let Err(e) = spawned {
                    st.finish_proc_conns(&target, Err(e.to_string()));
                }
            }
            Effect::ReadProcCommand { target, hooked } => {
                let tx = self.jobs_tx.clone();
                let job_target = target.clone();
                let spawned =
                    std::thread::Builder::new()
                        .name("proc-cmd".into())
                        .spawn(move || {
                            let cmd =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    crate::collect::proc_path::command_line_of(&job_target, &hooked)
                                }))
                                .unwrap_or_else(|_| {
                                    crate::model::fail("command line reader panicked")
                                });
                            let _ = tx.send(BgJob::ProcCommand {
                                target: job_target,
                                cmd,
                            });
                        });
                if let Err(e) = spawned {
                    st.finish_proc_command(&target, crate::model::fail(e.to_string()));
                }
            }
            Effect::ApplyPriority { targets, priority } => {
                let outcome = crate::collect::proc_ctl::apply_priority(&targets, priority);
                let single = (targets.len() == 1)
                    .then(|| targets.first().map(|t| (t.name.as_str(), t.pid)))
                    .flatten();
                let (msg, err) = outcome.toast("priority updated", priority.label(), single);
                st.show_toast(msg, err, Instant::now());
            }
            Effect::RunRuntimes(job) => {
                let (pid, name) = (job.pid, job.name.clone());
                let tx = self.jobs_tx.clone();
                // Thread curta por pedido (sob demanda, raro): a interface segue respondendo.
                let spawned =
                    std::thread::Builder::new()
                        .name("runtimes".into())
                        .spawn(move || {
                            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                job.run()
                            }))
                            .unwrap_or_else(|_| crate::model::fail("module reader panicked"));
                            let _ = tx.send(BgJob::Runtimes(job.pid, job.name, r));
                        });
                if let Err(e) = spawned {
                    st.finish_runtimes(pid, name, crate::model::fail(e.to_string()));
                }
            }
            Effect::StartUpdate(version) => {
                if let Some(u) = self.updates {
                    *self.applying = Some(crate::update::spawn_apply(version, u.mode.clone()));
                    crate::terminal::vt::set_taskbar_progress(
                        crate::terminal::vt::TaskbarProgress::Indeterminate,
                    );
                }
            }
            Effect::CopyClipboard { text, label } => {
                if crate::terminal::vt::copy_to_clipboard(&text) {
                    st.show_toast(
                        format!("copied {label} to clipboard"),
                        false,
                        Instant::now(),
                    );
                } else {
                    st.show_toast("clipboard unavailable", true, Instant::now());
                }
            }
        }
        None
    }
}

fn event_loop(
    // The terminal and the buffer its frames are built in.
    (terminal, frame): (&mut UiTerminal, &FrameBuf),
    engine: &Engine,
    stop: &AtomicBool,
    cfg: &mut crate::config::Store,
    updates: Option<&UpdateCtx>,
    auto_glyphs: glyphs::Glyphs,
    // The terminal's capabilities and, inside the portable Windows Terminal, its window.
    (caps, wt_host): (
        crate::terminal::caps::TerminalCaps,
        Option<crate::terminal::HostWindow>,
    ),
) -> std::io::Result<Outcome> {
    let no_color = theme::no_color();
    let mut st = view::State::new(engine.interval_ms());
    st.sync_config(cfg.config(), cfg.warnings(), no_color);
    st.prefs.interval_ms = engine.interval_ms();
    st.refresh_hz = crate::win::primary_refresh_hz();
    crate::i18n::set(cfg.config().prefs.language);
    // Config editado com o wintop aberto: a data do arquivo é conferida a cada 2 s.
    let mut cfg_checked = Instant::now();
    // Window placement read every 2 s (one cheap user32 call) and saved when it moves, so closing
    // the terminal window with its X button keeps the last position too.
    let mut placement_checked = Instant::now();
    let (jobs_tx, jobs_rx) = std::sync::mpsc::channel::<BgJob>();
    let mut seen = Seen::default();
    let mut dirty = true;
    let mut last_second = (u16::MAX, 0, 0);
    let mut applying: Option<crate::update::ApplyHandle> = None;
    // Built on the first Sixel frame and dropped when Sixel is off (modal, other symbols).
    let mut sixel_enc: Option<sixel::Encoder> = None;
    let mut prev_sixel_items: Vec<sixel::SixelItem> = Vec::new();
    // Index of the shown item each current item matched (`usize::MAX` = changed).
    let mut shown_idx: Vec<usize> = Vec::new();
    // The Sixel images must be rebuilt: anything but a text-only redraw (FPS number, clock).
    let mut graphs_dirty = true;
    let mut prev_sixel_palette: Option<[(u8, u8, u8); 5]> = None;
    let mut prev_layout_key: Option<(
        view::Tab,
        Option<view::Zoom>,
        bool,
        bool,
        bool,
        view::SensorsView,
    )> = None;
    let mut changed_items: Vec<bool> = Vec::new();
    let mut erase_runs: Vec<(u16, u16, u16)> = Vec::new();
    let mut resized = false;
    let mut rt = LoopRuntime {
        engine,
        cfg,
        jobs_tx: &jobs_tx,
        updates,
        applying: &mut applying,
        no_color,
        auto_glyphs,
    };

    let console_in = crate::win::ConsoleInput::open().ok();

    while !stop.load(Ordering::Relaxed) {
        // Versão nova: a resposta da consulta abre a pergunta (uma vez por abertura), mas só
        // quando nada mais captura o teclado.
        if let Some(u) = rt.updates
            && matches!(st.modal, view::Modal::None)
            && let Ok(v) = u.rx.try_recv()
        {
            let shown = st.on_update_offer(v);
            dirty |= shown;
            graphs_dirty |= shown;
        }
        match poll_apply(rt.applying, &mut st) {
            Some(Ok(pending)) => {
                crate::terminal::vt::clear_taskbar_progress();
                return Ok(Outcome::Restart(pending));
            }
            Some(Err(())) => {
                crate::terminal::vt::set_taskbar_progress(
                    crate::terminal::vt::TaskbarProgress::Error(100),
                );
                dirty = true;
                graphs_dirty = true;
            }
            None => {
                if let Some(handle) = rt.applying.as_ref() {
                    let state = match handle.progress() {
                        crate::update::UpdateProgress::Downloading(pct) => {
                            crate::terminal::vt::TaskbarProgress::Normal(pct)
                        }
                        crate::update::UpdateProgress::Indeterminate => {
                            crate::terminal::vt::TaskbarProgress::Indeterminate
                        }
                    };
                    crate::terminal::vt::set_taskbar_progress(state);
                }
            }
        }
        // Resultados de gravações assíncronas do `config.toml`.
        for ev in rt.cfg.poll() {
            handle_store_event(ev, rt.cfg, &mut st);
            dirty = true;
            graphs_dirty = true;
        }
        // Cada redesenho também acorda o terminal (que conta no orçamento de CPU): as fontes
        // fora de fase esperam o próximo tick da coleta rápida quando a tela não depende delas.
        while let Ok(job) = jobs_rx.try_recv() {
            match job {
                BgJob::Runtimes(pid, name, r) => st.finish_runtimes(pid, name, r),
                BgJob::Toast { text, err } => st.show_toast(text, err, Instant::now()),
                BgJob::ProcPath {
                    target,
                    path,
                    started_at,
                    elapsed_secs,
                } => st.finish_proc_path(&target, path, started_at, elapsed_secs),
                BgJob::ProcCommand { target, cmd } => st.finish_proc_command(&target, cmd),
                BgJob::ProcConns { target, conns } => st.finish_proc_conns(&target, conns),
            }
            dirty = true;
            graphs_dirty = true;
        }
        if cfg_checked.elapsed() >= CONFIG_CHECK {
            cfg_checked = Instant::now();
            if rt.cfg.check_reload() == Some(crate::config::StoreEvent::Reloaded) {
                let effects = st.apply_config(rt.cfg.config(), rt.cfg.warnings(), no_color);
                for eff in effects {
                    if let Some(outcome) = rt.execute(eff, &mut st) {
                        return Ok(outcome);
                    }
                }
                dirty = true;
                graphs_dirty = true;
            }
        }
        let (ing_dirty, ing_graphs) = st.ingest(rt.engine, &mut seen);
        dirty |= ing_dirty;
        graphs_dirty |= ing_graphs;
        // A clock-only redraw leaves the graphs as they are.
        dirty |= tick_clock(&mut st, &mut last_second);
        if placement_checked.elapsed() >= PLACEMENT_CHECK {
            placement_checked = Instant::now();
            remember_placement(wt_host, rt.cfg, &mut st);
        }
        // Expira a mensagem curta mesmo com a tela pausada (mantém `view::draw` puro).
        if st.expire_toast(Instant::now()) {
            dirty = true;
            graphs_dirty = true;
            if rt.applying.is_none() {
                crate::terminal::vt::clear_taskbar_progress();
            }
        }
        // Minimized, nothing is drawn (the state above keeps recording history, min/max and
        // events); restored, the whole screen is redrawn at once.
        let minimized = wt_host.map_or_else(crate::win::is_console_minimized, |h| h.is_minimized());
        if minimized != st.minimized {
            if !minimized {
                dirty = true;
                resized = true;
                graphs_dirty = true;
            }
            st.minimized = minimized;
            // The lists nobody sees stop being collected; restored, they are read at once.
            rt.engine.set_view(st.view());
        }
        if dirty && !minimized {
            let sixel_cell = if st.prefs.graph_symbols.wants_sixel()
                && caps.sixel
                && matches!(st.modal, view::Modal::None)
            {
                caps.cell_px
            } else {
                None
            };
            let use_sixel = sixel_cell.is_some();
            let layout_key = (
                st.tab,
                st.zoom(),
                st.hide_game(),
                st.proc_detail.is_some(),
                st.gpu_detail.is_some(),
                st.sensors_view,
            );
            // Only do a full synchronized clear on major view transitions (leaving Sixel mode,
            // terminal resize, tab/zoom/drawer/sensors-view switch). In-tab minor shifts never
            // clear the whole screen — only vacated blank cells are space-erased.
            let view_switched = prev_layout_key.is_some_and(|k| k != layout_key);
            let need_clear_before =
                !prev_sixel_items.is_empty() && (!use_sixel || resized || view_switched);
            resized = false;
            if !use_sixel {
                sixel_enc = None;
            }
            // Text-only redraw over unchanged graphs: the images on screen stay, and no Sixel
            // item is built, compared or encoded.
            let mut keep_images = use_sixel
                && !graphs_dirty
                && !need_clear_before
                && !view_switched
                && !prev_sixel_items.is_empty()
                && prev_sixel_palette == Some(sixel::palette_signature());

            if caps.sync_update {
                use ratatui::crossterm::terminal::BeginSynchronizedUpdate;
                let _ =
                    ratatui::crossterm::queue!(&mut *frame.borrow_mut(), BeginSynchronizedUpdate);
            }
            if need_clear_before {
                let _ = terminal.clear();
                prev_sixel_items.clear();
                prev_sixel_palette = None;
            }
            let mut items = Vec::new();
            erase_runs.clear();
            let draw_res = loop {
                if keep_images {
                    sixel::begin_frame_keep_existing();
                } else {
                    sixel::begin_frame(use_sixel);
                }
                let res = terminal
                    .draw(|f| {
                        view::draw(f, &mut st);
                        if use_sixel && !keep_images {
                            items = sixel::take_items();
                            if !prev_sixel_items.is_empty() {
                                collect_vacated_sixel_runs(
                                    &prev_sixel_items,
                                    &items,
                                    f.buffer_mut(),
                                    &mut erase_runs,
                                );
                            }
                        }
                    })
                    .map(|f| f.area.height);
                // A text line that came or went moved a graph: draw again, with the images, in
                // the same frame (the second pass only adds what the first one left out).
                if keep_images && !sixel::kept_layout_matches(&prev_sixel_items) && res.is_ok() {
                    keep_images = false;
                    continue;
                }
                break res;
            };
            if !use_sixel {
                let _ = sixel::take_items();
            }
            if keep_images {
                prev_layout_key = Some(layout_key);
            } else if let Ok(term_h) = draw_res
                && let Some(cell) = sixel_cell
            {
                let cur_palette = sixel::palette_signature();
                let force_all =
                    prev_sixel_items.is_empty() || prev_sixel_palette != Some(cur_palette);
                let enc = sixel_enc.get_or_insert_with(sixel::Encoder::default);
                if force_all {
                    enc.reset_cache();
                }
                changed_items.clear();
                changed_items.reserve(items.len());
                shown_idx.clear();
                // A widget that went away is forgotten, so it is drawn whole when it returns.
                let mut any_changed =
                    !erase_runs.is_empty() || items.len() != prev_sixel_items.len();
                for (idx, item) in items.iter().enumerate() {
                    let same = |p: &sixel::SixelItem| sixel::visually_equal(p, item, cell);
                    let shown = if force_all {
                        None
                    } else if prev_sixel_items.get(idx).is_some_and(same) {
                        Some(idx)
                    } else {
                        prev_sixel_items.iter().position(same)
                    };
                    any_changed |= shown.is_none();
                    changed_items.push(shown.is_none());
                    shown_idx.push(shown.unwrap_or(usize::MAX));
                }
                if any_changed {
                    enc.encode_frame_into(
                        &mut frame.borrow_mut(),
                        &items,
                        &changed_items,
                        &erase_runs,
                        cell,
                        term_h,
                    );
                    // Items not resent keep the values that are on screen.
                    for (item, &i) in items.iter_mut().zip(&shown_idx) {
                        if let Some(shown) = prev_sixel_items.get(i) {
                            sixel::keep_shown(item, shown);
                        }
                    }
                    prev_sixel_items = items;
                    prev_sixel_palette = Some(cur_palette);
                }
                prev_layout_key = Some(layout_key);
            } else if !use_sixel {
                prev_layout_key = Some(layout_key);
            }
            if caps.sync_update {
                use ratatui::crossterm::terminal::EndSynchronizedUpdate;
                let _ = ratatui::crossterm::queue!(&mut *frame.borrow_mut(), EndSynchronizedUpdate);
            }
            // The whole frame in one write.
            let written = emit_frame(frame);
            draw_res?;
            written?;
            dirty = false;
            if !keep_images {
                graphs_dirty = false;
            }
        }
        let deadline = Instant::now() + poll_timeout(st.prefs.interval_ms);
        while !stop.load(Ordering::Relaxed) {
            let rem = deadline.saturating_duration_since(Instant::now());
            if !wait_input(console_in.as_ref(), rem)? {
                break;
            }
            // Drain the queue (e.g. dozens of Resize events while dragging the window) before
            // redrawing; mouse moves, drags and button releases (no action uses them) are dropped
            // without waking the outer loop.
            let mut only_moved = true;
            loop {
                let (ev_dirty, effects) = match event::read()? {
                    Event::Mouse(m)
                        if matches!(
                            m.kind,
                            event::MouseEventKind::Moved
                                | event::MouseEventKind::Drag(_)
                                | event::MouseEventKind::Up(_)
                        ) =>
                    {
                        (false, Vec::new())
                    }
                    Event::Key(k) => {
                        only_moved = false;
                        st.on_key(k, &rt.cfg.config().colors, rt.updates.is_some())
                    }
                    Event::Paste(s) => {
                        only_moved = false;
                        (st.on_paste(&s), Vec::new())
                    }
                    Event::Resize(..) => {
                        only_moved = false;
                        resized = true;
                        (true, Vec::new())
                    }
                    Event::Mouse(m) => {
                        only_moved = false;
                        st.on_mouse(m, &rt.cfg.config().colors)
                    }
                    _ => (false, Vec::new()),
                };
                dirty |= ev_dirty;
                graphs_dirty |= ev_dirty || !effects.is_empty();
                for eff in effects {
                    if let Some(outcome) = rt.execute(eff, &mut st) {
                        return Ok(outcome);
                    }
                }
                if !event::poll(Duration::ZERO)? {
                    break;
                }
            }
            if !only_moved || dirty || Instant::now() >= deadline {
                break;
            }
        }
    }
    Ok(Outcome::Quit)
}

const CONFIG_CHECK: Duration = Duration::from_secs(2);

/// Collects contiguous horizontal `(x, y, width)` runs of cells that previously held Sixel
/// graphics (`prev_items`), are no longer covered by any current Sixel rect (`cur_items`), AND
/// were left as unstyled spaces in `buf` (so `ratatui`'s diff skipped writing them).
///
/// The bottom text row of a rect that was not on screen before counts as uncovered: an image is
/// floored to whole 6-pixel bands, so it leaves the last pixels of that row as they were.
fn collect_vacated_sixel_runs(
    prev_items: &[sixel::SixelItem],
    cur_items: &[sixel::SixelItem],
    buf: &ratatui::buffer::Buffer,
    out: &mut Vec<(u16, u16, u16)>,
) {
    out.clear();
    let covered = |x: u16, y: u16| {
        cur_items.iter().any(|it| {
            let r = it.rect();
            r.contains((x, y).into())
                && (y + 1 < r.bottom() || prev_items.iter().any(|p| p.rect() == r))
        })
    };
    let area = buf.area;
    let is_default_blank = |c: &ratatui::buffer::Cell| {
        c.symbol() == " "
            && c.fg == ratatui::style::Color::Reset
            && c.bg == ratatui::style::Color::Reset
            && c.modifier.is_empty()
    };
    for prev in prev_items {
        // Fast path: skip rects that still exist unchanged in `cur_items`.
        if cur_items.iter().any(|it| it.rect() == prev.rect()) {
            continue;
        }
        let r = prev.rect().intersection(area);
        for y in r.top()..r.bottom() {
            let mut x = r.left();
            while x < r.right() {
                if !covered(x, y)
                    && let Some(cell) = buf.cell((x, y))
                    && is_default_blank(cell)
                {
                    let start = x;
                    x += 1;
                    while x < r.right()
                        && !covered(x, y)
                        && let Some(c) = buf.cell((x, y))
                        && is_default_blank(c)
                    {
                        x += 1;
                    }
                    out.push((start, y, x - start));
                } else {
                    x += 1;
                }
            }
        }
    }
}

/// Atualização em aplicação: `Some(Ok)` = pronta para reiniciar; `Some(Err)` = falhou (aviso já
/// na tela); `None` = nada novo.
fn poll_apply(
    applying: &mut Option<crate::update::ApplyHandle>,
    st: &mut view::State,
) -> Option<Result<crate::install::PendingRestart, ()>> {
    let r = match applying.as_ref()?.try_recv() {
        Ok(r) => r,
        Err(TryRecvError::Empty) => return None,
        // A thread não chegou a rodar (ou morreu sem responder).
        Err(TryRecvError::Disconnected) => Err("update thread did not start".into()),
    };
    *applying = None;
    Some(r.map_err(|e| {
        crate::debug::debug_log!("update", "apply failed: {e}");
        st.modal = view::Modal::None;
        st.show_toast(format!("update failed: {e}"), true, Instant::now());
    }))
}

/// Relógio da barra de abas: o tick da coleta já redesenha a cada segundo; só com um intervalo
/// maior o relógio pede redesenho próprio.
const PLACEMENT_CHECK: Duration = Duration::from_secs(2);

/// Saves the portable terminal window's placement when `remember_window` is on and it moved.
fn remember_placement(
    host: Option<crate::terminal::HostWindow>,
    cfg: &mut crate::config::Store,
    st: &mut view::State,
) {
    // Before reading the placement: it switches the thread's DPI awareness twice.
    if !cfg.config().remember_window {
        return;
    }
    let Some(rect) = host.and_then(|h| h.placement()) else {
        return;
    };
    if cfg.config().window_rect == Some(rect) {
        return;
    }
    let mut c = cfg.config().clone();
    c.window_rect = Some(rect);
    if let Some(ev) = cfg.save(&c) {
        handle_store_event(ev, cfg, st);
    }
}

fn tick_clock(st: &mut view::State, last_second: &mut (u16, u16, u16)) -> bool {
    let now = clock();
    if now == *last_second {
        return false;
    }
    *last_second = now;
    use std::fmt::Write as _;
    st.clock.clear();
    let _ = write!(st.clock, "{:02}:{:02}:{:02}", now.0, now.1, now.2);
    // Monitor refresh rate (the FPS ceiling) read again every 10 s: it changes with the display
    // mode.
    if now.2.is_multiple_of(10) {
        st.refresh_hz = crate::win::primary_refresh_hz();
    }
    // Paused, the screen stays as it is.
    !st.paused && st.prefs.interval_ms > 1000
}

/// Result of a short background job spawned by the UI loop (on-demand runtimes, file location,
/// process detail path/command line).
enum BgJob {
    Runtimes(u32, String, crate::model::Metric<Vec<&'static str>>),
    Toast {
        text: String,
        err: bool,
    },
    ProcPath {
        target: crate::collect::proc_ctl::ProcTarget,
        path: Result<String, String>,
        started_at: Option<String>,
        elapsed_secs: Option<u64>,
    },
    ProcCommand {
        target: crate::collect::proc_ctl::ProcTarget,
        cmd: crate::model::Metric<String>,
    },
    ProcConns {
        target: crate::collect::proc_ctl::ProcTarget,
        conns: Result<Vec<crate::collect::proc_net::ProcConn>, String>,
    },
}

/// Hora local (hora, minuto, segundo) para a barra de abas.
fn clock() -> (u16, u16, u16) {
    let t = crate::win::local_time();
    (t.wHour, t.wMinute, t.wSecond)
}

#[cfg(test)]
mod controller_tests {
    use super::*;
    use ratatui::crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use view::Effect;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    /// Gravar e avisar o motor decorrem do que mudou: o tema troca a paleta e grava; a recarga
    /// do `config.toml` editado aplica as preferências sem regravar o arquivo que acabou de ser
    /// lido; esconder a caixa de jogo tira o zoom dela.
    #[test]
    fn efeitos_derivados_das_preferencias() {
        let mut st = view::State::new(1000);
        st.prefs.theme = "default".into();
        let colors = vec![("border".to_string(), "#010203".to_string())];
        // Changing theme inside the Options menu emits SetTheme + SaveConfig.
        let _ = st.on_key(key(KeyCode::F(2)), &colors, false);
        let (_, eff) = st.on_key(key(KeyCode::Right), &colors, false);
        assert_eq!(
            eff,
            vec![
                Effect::SetTheme {
                    name: st.prefs.theme.clone(),
                    colors: colors.clone(),
                    honor_no_color: false,
                },
                Effect::SaveConfig
            ]
        );
        let _ = st.on_key(key(KeyCode::Esc), &colors, false);
        // Tecla sem preferência nem aba: nada.
        let (_, eff) = st.on_key(key(KeyCode::Char('p')), &colors, false);
        assert!(eff.is_empty(), "{eff:?}");
        // `t` and `d` are no longer top-level shortcuts (moved into the Options menu).
        let (dirty_t, eff_t) = st.on_key(key(KeyCode::Char('t')), &colors, false);
        let (dirty_d, eff_d) = st.on_key(key(KeyCode::Char('d')), &colors, false);
        assert!(!dirty_t && eff_t.is_empty());
        assert!(!dirty_d && eff_d.is_empty());

        let c = crate::config::Config {
            prefs: crate::config::Prefs {
                interval_ms: 2500,
                show_game: false,
                ..Default::default()
            },
            ..Default::default()
        };
        st.set_zoom(Some(view::Zoom::Game));
        let eff = st.apply_config(&c, &[], false);
        assert!(!eff.contains(&Effect::SaveConfig), "{eff:?}");
        assert!(eff.contains(&Effect::SetInterval(2500)), "{eff:?}");
        assert_eq!(st.prefs.interval_ms, 2500);
        assert!(st.hide_game() && st.zoom().is_none());
    }

    /// Every way out of `run` goes through `TerminalSession`, which undoes all of these.
    #[test]
    fn terminal_session_undoes_every_mode() {
        MOUSE_ON.store(true, Ordering::Relaxed);
        PASTE_ON.store(true, Ordering::Relaxed);
        crate::terminal::vt::set_terminal_bg(Some((1, 2, 3)));
        assert!(crate::terminal::vt::terminal_bg_is_set());
        drop(TerminalSession { is_tty: false });
        assert!(!MOUSE_ON.load(Ordering::Relaxed) && !PASTE_ON.load(Ordering::Relaxed));
        assert!(!crate::terminal::vt::terminal_bg_is_set());
    }

    #[test]
    fn espera_acompanha_o_intervalo() {
        assert_eq!(poll_timeout(100), Duration::from_millis(50));
        assert_eq!(poll_timeout(1000), Duration::from_millis(100));
        assert_eq!(poll_timeout(10), Duration::from_millis(25));
    }

    #[test]
    fn modal_exclusivo_esc_em_camadas_e_caps_lock() {
        let mut st = view::State::new(1000);
        st.prefs.theme = "default".into();

        // Zoom na aba Geral: Esc desfaz o zoom antes de sair.
        let (dirty, eff) = st.on_key(key(KeyCode::Char('Z')), &[], false);
        assert!(dirty && eff.is_empty() && st.zoom() == Some(view::Zoom::Cpu));
        let (dirty, eff) = st.on_key(key(KeyCode::Esc), &[], false);
        assert!(dirty && eff.is_empty() && st.zoom().is_none());

        // Ajuda abre e fecha em qualquer tecla; Ctrl+C ainda sai.
        let (dirty, eff) = st.on_key(key(KeyCode::Char('?')), &[], false);
        assert!(dirty && eff.is_empty() && st.modal == view::Modal::Help { offset: 0, max: 0 });
        assert!(!st.on_update_offer("2.0.0".into()));
        let (dirty, eff) = st.on_key(key(KeyCode::Char('x')), &[], false);
        assert!(dirty && eff.is_empty() && st.modal == view::Modal::None);

        // Oferta de atualização abre com modal livre; `y` inicia atualização; Ctrl+C sai.
        assert!(st.on_update_offer("2.0.0".into()));
        let (_, eff) = st.on_key(key(KeyCode::Char('Y')), &[], true);
        assert_eq!(eff, vec![Effect::StartUpdate("2.0.0".into())]);
        assert_eq!(
            st.modal,
            view::Modal::Update(view::UpdateUi::Applying("2.0.0".into()))
        );
        // Enquanto aplica, tecla comum não fecha; Ctrl+C sai.
        let (_, eff) = st.on_key(key(KeyCode::Esc), &[], true);
        assert!(eff.is_empty());
        let (_, eff) = st.on_key(ctrl(KeyCode::Char('C')), &[], true);
        assert_eq!(eff, vec![Effect::Quit]);

        // Aba Processos + filtro: `/` abre Modal::Filter, texto mantém maiúsculas, Enter fecha,
        // 1º Esc limpa o filtro, 2º Esc sai.
        st.modal = view::Modal::None;
        let (_, eff) = st.on_key(key(KeyCode::Char('2')), &[], false);
        assert_eq!(st.tab, view::Tab::Processes);
        assert_eq!(
            eff,
            vec![Effect::SetView(crate::model::View {
                procs: true,
                gpu: false,
                conns: false,
                net: true,
                full_procs: true,
            })]
        );
        let _ = st.on_key(key(KeyCode::Char('/')), &[], false);
        assert!(st.is_filtering());
        let _ = st.on_key(key(KeyCode::Char('A')), &[], false);
        let _ = st.on_key(key(KeyCode::Char('b')), &[], false);
        assert_eq!(st.filter, "Ab");
        let _ = st.on_key(key(KeyCode::Enter), &[], false);
        assert_eq!(st.modal, view::Modal::None);
        assert_eq!(st.filter, "Ab");
        let (_, eff) = st.on_key(key(KeyCode::Esc), &[], false);
        assert!(eff.is_empty() && st.filter.is_empty());
        // Second Esc at the clean root does nothing (never quits or opens a modal); F2 opens Options.
        let (dirty, eff) = st.on_key(key(KeyCode::Esc), &[], false);
        assert!(!dirty && eff.is_empty() && st.modal == view::Modal::None);
        let (dirty, eff) = st.on_key(key(KeyCode::F(2)), &[], false);
        assert!(dirty && eff.is_empty() && matches!(st.modal, view::Modal::Options(_)));
        let (dirty, eff) = st.on_key(key(KeyCode::Esc), &[], false);
        assert!(dirty && eff.is_empty() && st.modal == view::Modal::None);

        // Caps Lock em atalhos: `+`, `-`, `T`, `P`, `Q`.
        let (_, eff) = st.on_key(key(KeyCode::Char('+')), &[], false);
        assert_eq!(st.prefs.interval_ms, 1100);
        assert_eq!(eff, vec![Effect::SetInterval(1100), Effect::SaveConfig]);
        let (_, eff) = st.on_key(key(KeyCode::Char('P')), &[], false);
        // Paused, the lists stop being collected.
        assert_eq!(eff, vec![Effect::SetView(crate::model::View::default())]);
        assert!(st.paused);
        let (_, eff) = st.on_key(key(KeyCode::Char('Q')), &[], false);
        assert_eq!(eff, vec![Effect::Quit]);
    }

    #[test]
    fn mouse_ignorado_durante_filtro_e_modais() {
        let mut st = view::State::new(1000);
        st.set_tab(view::Tab::Processes);
        st.hits.tabs.push((0, 10, view::Tab::Overview));
        let click_tab = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 2,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        for modal in [
            view::Modal::Filter,
            view::Modal::Help { offset: 0, max: 0 },
            view::Modal::ConfirmEnd {
                pid: 1,
                name: "x.exe".into(),
                create: 10,
            },
            view::Modal::Update(view::UpdateUi::Offer("2.0.0".into())),
        ] {
            st.modal = modal;
            let (dirty, eff) = st.on_mouse(click_tab, &[]);
            assert!(!dirty && eff.is_empty());
            assert_eq!(st.tab, view::Tab::Processes);
        }
        // Sem modal, o mesmo clique troca de aba e pede `SetView`.
        st.modal = view::Modal::None;
        let (dirty, eff) = st.on_mouse(click_tab, &[]);
        assert!(dirty);
        assert_eq!(st.tab, view::Tab::Overview);
        assert_eq!(eff, vec![Effect::SetView(crate::model::View::default())]);
    }

    #[test]
    fn toast_expira_mesmo_com_tela_pausada() {
        let mut st = view::State::new(1000);
        st.paused = true;
        let t0 = Instant::now();
        st.show_toast("ended x.exe (PID 1)", false, t0);
        assert!(!st.expire_toast(t0 + view::TOAST_FOR - Duration::from_millis(1)));
        assert!(st.toast.is_some());
        assert!(st.expire_toast(t0 + view::TOAST_FOR));
        assert!(st.toast.is_none());
    }

    #[test]
    fn atalho_f_oculta_jogo_salva_config_e_pula_zoom_do_jogo() {
        let mut st = view::State::new(1000);
        assert!(!st.hide_game());
        // Com zoom no jogo, `f` oculta, sai do zoom e pede SaveConfig.
        st.set_zoom(Some(view::Zoom::Game));
        let (dirty, eff) = st.on_key(key(KeyCode::Char('F')), &[], false);
        assert!(dirty && st.hide_game() && st.zoom().is_none());
        assert_eq!(eff, vec![Effect::SaveConfig]);
        // Com o jogo oculto, o ciclo de `z` vai até Disks e volta a None (pula Game).
        for want in [
            Some(view::Zoom::Cpu),
            Some(view::Zoom::Gpu),
            Some(view::Zoom::Net),
            Some(view::Zoom::Disks),
            None,
        ] {
            let _ = st.on_key(key(KeyCode::Char('z')), &[], false);
            assert_eq!(st.zoom(), want);
        }
        // `f` de novo reexibe o jogo.
        let (dirty, eff) = st.on_key(key(KeyCode::Char('f')), &[], false);
        assert!(dirty && !st.hide_game());
        assert_eq!(eff, vec![Effect::SaveConfig]);
        // Em outra aba, `f` não altera `hide_game`.
        st.set_tab(view::Tab::Processes);
        let (dirty, eff) = st.on_key(key(KeyCode::Char('f')), &[], false);
        assert!(!dirty && eff.is_empty() && !st.hide_game());
    }

    #[test]
    fn paste_so_no_filtro_e_navegacao_tab_e_ajuda() {
        let mut st = view::State::new(1000);
        // Fora do filtro, colar texto nunca dispara atalhos nem altera filtro.
        assert!(!st.on_paste("q\ndel"));
        assert!(st.filter.is_empty());

        // Dentro do filtro: só a primeira linha, sem controles, limitado a 64 caracteres.
        st.modal = view::Modal::Filter;
        assert!(st.on_paste("game\x07.exe\r\nsegunda linha"));
        assert_eq!(st.filter, "game.exe");
        st.modal = view::Modal::None;

        // `Tab` e `Shift+Tab` ciclam as 5 abas; `d` não atua fora do menu. A visão do motor só
        // é avisada quando muda (Sensores -> Eventos -> Geral não liga nem desliga coleta nenhuma).
        for (want, view_changed) in [
            (view::Tab::Processes, true),
            (view::Tab::Gpu, true),
            (view::Tab::Sensors, true),
            (view::Tab::Events, false),
            (view::Tab::Overview, false),
        ] {
            let (dirty, eff) = st.on_key(key(KeyCode::Tab), &[], false);
            assert!(dirty && st.tab == want, "{want:?}");
            assert_eq!(
                eff,
                if view_changed {
                    vec![Effect::SetView(st.view())]
                } else {
                    vec![]
                },
                "{want:?}"
            );
        }
        let (_, _) = st.on_key(key(KeyCode::BackTab), &[], false);
        assert_eq!(st.tab, view::Tab::Events);
        let (dirty, eff) = st.on_key(key(KeyCode::Char('d')), &[], false);
        assert!(!dirty && eff.is_empty());

        // Rolagem da ajuda com j/k/Home/End e fechamento com Esc.
        let _ = st.on_key(key(KeyCode::Char('?')), &[], false);
        assert_eq!(st.modal, view::Modal::Help { offset: 0, max: 0 });
        st.modal = view::Modal::Help { offset: 0, max: 10 };
        let _ = st.on_key(key(KeyCode::Down), &[], false);
        assert_eq!(st.modal, view::Modal::Help { offset: 1, max: 10 });
        let _ = st.on_key(key(KeyCode::End), &[], false);
        assert_eq!(
            st.modal,
            view::Modal::Help {
                offset: 10,
                max: 10
            }
        );
        let _ = st.on_key(key(KeyCode::Home), &[], false);
        assert_eq!(st.modal, view::Modal::Help { offset: 0, max: 10 });
        let _ = st.on_key(key(KeyCode::Esc), &[], false);
        assert_eq!(st.modal, view::Modal::None);
    }

    #[test]
    fn clique_apos_troca_de_aba_nao_altera_tabela_da_outra_aba() {
        let mut st = view::State::new(1000);
        st.set_tab(view::Tab::Processes);
        st.hits.tabs.push((0, 10, view::Tab::Overview));
        st.hits.list = Some(view::ListHit {
            header_y: 2,
            cols: vec![(0, 8, 0)],
            body: ratatui::layout::Rect::new(0, 3, 20, 5),
            offset: 0,
            len: 5,
        });
        let gpu_sort_before = st.gpu_table.sort;
        // 1º clique troca para Overview e deve limpar `hits.list`.
        let _ = st.on_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 2,
                row: 0,
                modifiers: KeyModifiers::NONE,
            },
            &[],
        );
        assert_eq!(st.tab, view::Tab::Overview);
        assert!(st.hits.list.is_none());
        // Mesmo que haja hits residuais no mesmo lote, clicar na tabela em Overview não altera `gpu_table`.
        st.hits.list = Some(view::ListHit {
            header_y: 2,
            cols: vec![(0, 8, 0)],
            body: ratatui::layout::Rect::new(0, 3, 20, 5),
            offset: 0,
            len: 5,
        });
        let (dirty, _) = st.on_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 2,
                row: 2,
                modifiers: KeyModifiers::NONE,
            },
            &[],
        );
        assert!(!dirty);
        assert_eq!(st.gpu_table.sort, gpu_sort_before);
        assert!(!st.gpu_table.reverse);
    }

    #[test]
    fn sensor_scroll_pagedown_nao_passa_do_fim() {
        let mut st = view::State::new(1000);
        st.set_tab(view::Tab::Sensors);
        st.sensors = view::SensorScroll {
            offset: 2,
            overflow: true,
            beyond: 3,
        };
        let (dirty, _) = st.on_key(key(KeyCode::PageDown), &[], false);
        assert!(dirty);
        assert_eq!(st.sensors.offset, 5);
    }

    #[test]
    fn filtro_digitado_recusa_bidi_override() {
        let mut st = view::State::new(1000);
        st.set_tab(view::Tab::Processes);
        st.modal = view::Modal::Filter;
        let (dirty, _) = st.on_key(key(KeyCode::Char('\u{202E}')), &[], false);
        assert!(!dirty);
        assert!(st.filter.is_empty());
        assert!(!st.on_paste("\u{202E}"));
        assert!(st.filter.is_empty());
        assert!(st.on_paste("a\u{2066}b"));
        assert_eq!(st.filter, "ab");
    }

    #[test]
    fn options_menu_theme_under_no_color_exits_mono_and_saves_all_prefs() {
        let prev = theme::th();
        let mut st = view::State::new(1000);
        let init = theme::build_with_no_color("default", &[], true);
        theme::set(init);
        assert!(theme::th().is_mono());
        st.sync_config(&crate::config::Config::default(), &[], true);
        assert_eq!(st.theme_name(), "mono");
        // Another option saved meanwhile keeps the theme the user configured.
        let (_, eff) = st.on_key(key(KeyCode::Char('+')), &[], false);
        assert!(eff.contains(&Effect::SaveConfig));
        assert_eq!(st.prefs.theme, "default");
        assert_eq!(st.theme_name(), "mono");

        // F2 opens Options on Interface -> Theme; Right changes theme and disables honor_no_color.
        let (dirty, eff) = st.on_key(key(KeyCode::F(2)), &[], false);
        assert!(dirty && eff.is_empty() && matches!(st.modal, view::Modal::Options(_)));
        let (dirty, eff) = st.on_key(key(KeyCode::Right), &[], false);
        assert!(dirty);
        let next = theme::build_with_no_color(st.theme_name(), &[], false);
        theme::set(next);
        assert!(!theme::th().is_mono());
        assert!(eff.iter().any(|e| matches!(
            e,
            Effect::SetTheme {
                honor_no_color: false,
                ..
            }
        )));
        theme::set(prev);
    }

    #[test]
    fn balao_afinidade_e_prioridade_teclado_e_mouse() {
        use crate::collect::proc_ctl::{AffinityInfo, Priority, ProcTarget};
        let mut st = view::State::new(1000);
        st.set_tab(view::Tab::Processes);
        st.procs = Some(Arc::new(Ok(vec![
            crate::model::Proc {
                pid: 100,
                parent: 4,
                name: "app.exe".into(),
                create: 10,
                cpu: 12.0,
                mem: 1024,
                commit: 2048,
                threads: 4,
                handles: 20,
                ..Default::default()
            },
            crate::model::Proc {
                pid: 200,
                parent: 100,
                name: "worker.exe".into(),
                create: 20,
                cpu: 2.0,
                mem: 512,
                commit: 1024,
                threads: 2,
                handles: 10,
                ..Default::default()
            },
        ])));

        // `o` opens the location of the selected process only (CPU order: app.exe first).
        let (dirty, eff) = st.on_key(key(KeyCode::Char('o')), &[], false);
        assert!(dirty);
        assert!(matches!(
            eff.as_slice(),
            [Effect::OpenLocation(t)] if t.pid == 100 && t.name == "app.exe" && t.create == 10
        ));

        // `a` emits OpenAffinity with the process and its descendant.
        let (dirty, eff) = st.on_key(key(KeyCode::Char('a')), &[], false);
        assert!(dirty);
        assert!(matches!(
            eff.as_slice(),
            [Effect::OpenAffinity { targets, .. }] if targets.len() == 2 && targets[0].pid == 100 && targets[1].pid == 200
        ));

        // Abre o modal de afinidade (16 threads, SMT ativo).
        let targets = vec![
            ProcTarget {
                pid: 100,
                name: "app.exe".into(),
                create: 10,
            },
            ProcTarget {
                pid: 200,
                name: "worker.exe".into(),
                create: 20,
            },
        ];
        st.modal = view::Modal::Affinity(view::AffinityUi::new(
            targets.clone(),
            AffinityInfo {
                process_mask: 0xFFFF,
                system_mask: 0xFFFF,
                group_count: 1,
            },
            true,
        ));
        // `c` limpa tudo; `Enter` com máscara 0 mostra aviso e não fecha.
        let (_, eff) = st.on_key(key(KeyCode::Char('c')), &[], false);
        assert!(eff.is_empty());
        let (_, eff) = st.on_key(key(KeyCode::Enter), &[], false);
        assert!(eff.is_empty());
        assert!(matches!(
            &st.modal,
            view::Modal::Affinity(ui) if ui.warn.is_some()
        ));
        // `e` seleciona threads pares (núcleos físicos), `Space` desmarca a 0, `Tab` muda para árvore.
        let _ = st.on_key(key(KeyCode::Char('e')), &[], false);
        let _ = st.on_key(key(KeyCode::Char(' ')), &[], false);
        let _ = st.on_key(key(KeyCode::Tab), &[], false);
        let (_, eff) = st.on_key(key(KeyCode::Enter), &[], false);
        assert_eq!(st.modal, view::Modal::None);
        assert!(matches!(
            eff.as_slice(),
            [Effect::ApplyAffinity {
                targets,
                mask,
                selected_cpus: 7,
                total_cpus: 16,
                ..
            }] if targets.len() == 2 && *mask == 0x5554
        ));

        // `n` emite OpenPriority; Realtime pede confirmação extra com `y`.
        let (_, eff) = st.on_key(key(KeyCode::Char('n')), &[], false);
        assert!(matches!(
            eff.as_slice(),
            [Effect::OpenPriority { targets, .. }] if targets.len() == 2
        ));
        st.modal = view::Modal::Priority(view::PriorityUi::new(targets, Priority::Normal));
        // `Home` vai para Realtime (índice 0); 1º Enter pede confirmação; `n` cancela confirmação;
        // 2º Enter + `y` aplica à árvore (`Tab`).
        let _ = st.on_key(key(KeyCode::Home), &[], false);
        let _ = st.on_key(key(KeyCode::Tab), &[], false);
        let (_, eff) = st.on_key(key(KeyCode::Enter), &[], false);
        assert!(eff.is_empty());
        assert!(matches!(
            &st.modal,
            view::Modal::Priority(ui) if ui.confirm_realtime
        ));
        let (_, eff) = st.on_key(key(KeyCode::Char('n')), &[], false);
        assert!(eff.is_empty());
        assert!(matches!(
            &st.modal,
            view::Modal::Priority(ui) if !ui.confirm_realtime
        ));
        let _ = st.on_key(key(KeyCode::Enter), &[], false);
        let (_, eff) = st.on_key(key(KeyCode::Char('y')), &[], false);
        assert_eq!(st.modal, view::Modal::None);
        assert!(matches!(
            eff.as_slice(),
            [Effect::ApplyPriority {
                targets,
                priority: Priority::Realtime,
                ..
            }] if targets.len() == 2
        ));
    }

    #[test]
    fn options_menu_keyboard_mouse_and_effects() {
        let mut st = view::State::new(1000);
        st.prefs.theme = "default".into();
        st.hits.options_btn = Some((100, 112));

        // Clicking [F2 Options] on row 0 opens the modal; clicking again closes it.
        let click_btn = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 105,
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        let (dirty, eff) = st.on_mouse(click_btn, &[]);
        assert!(dirty && eff.is_empty() && matches!(st.modal, view::Modal::Options(_)));
        let (dirty, eff) = st.on_mouse(click_btn, &[]);
        assert!(dirty && eff.is_empty() && st.modal == view::Modal::None);

        // Open via F2; navigate Interface: Language -> GraphSymbols -> UsagePctColor -> NetworkUnit -> Mouse.
        let _ = st.on_key(key(KeyCode::F(2)), &[], false);
        let _ = st.on_key(key(KeyCode::Down), &[], false);
        let (_, eff) = st.on_key(key(KeyCode::Right), &[], false);
        assert_eq!(st.prefs.language, crate::i18n::Lang::PtBr);
        assert!(eff.contains(&Effect::SetLanguage(crate::i18n::Lang::PtBr)));
        assert!(eff.contains(&Effect::SaveConfig));

        let _ = st.on_key(key(KeyCode::Down), &[], false);
        let (_, eff) = st.on_key(key(KeyCode::Right), &[], false);
        assert_eq!(st.prefs.graph_symbols, glyphs::Symbols::Sixel);
        assert!(eff.contains(&Effect::SetGraphSymbols(glyphs::Symbols::Sixel)));

        let _ = st.on_key(key(KeyCode::Down), &[], false);
        let (_, eff) = st.on_key(key(KeyCode::Enter), &[], false);
        assert!(!st.prefs.color_usage_pct && eff.contains(&Effect::SaveConfig));

        let _ = st.on_key(key(KeyCode::Down), &[], false);
        let (_, eff) = st.on_key(key(KeyCode::Right), &[], false);
        assert!(st.prefs.net_bytes && eff.contains(&Effect::SaveConfig));

        let _ = st.on_key(key(KeyCode::Down), &[], false);
        let (_, eff) = st.on_key(key(KeyCode::Enter), &[], false);
        assert!(!st.prefs.mouse && eff.contains(&Effect::SetMouse(false)));

        // Jump to section 2 (Overview) and cycle Graph window (row 1) + Storage Space (row 3).
        let _ = st.on_key(key(KeyCode::Char('2')), &[], false);
        let _ = st.on_key(key(KeyCode::Down), &[], false);
        let (_, eff) = st.on_key(key(KeyCode::Right), &[], false);
        assert_eq!(st.prefs.graph_window, crate::config::GraphWindow::Min1);
        assert!(eff.contains(&Effect::SaveConfig));
        let _ = st.on_key(key(KeyCode::Down), &[], false);
        let _ = st.on_key(key(KeyCode::Down), &[], false);
        let (_, eff) = st.on_key(key(KeyCode::Right), &[], false);
        assert_eq!(st.prefs.fold_pool, crate::config::FoldPool::Fold);
        assert!(eff.contains(&Effect::SaveConfig));

        // Jump to section 4 (Alerts) and step frametime alert.
        let _ = st.on_key(key(KeyCode::Char('4')), &[], false);
        let (_, eff) = st.on_key(key(KeyCode::Left), &[], false);
        assert!((st.prefs.frametime_alert_ms - 25.0).abs() < 1e-9);
        assert!(eff.contains(&Effect::SaveConfig));

        // Jump to section 5 (Updates and debug): toggle debug (row 1), activate Open config folder (row 2).
        let _ = st.on_key(key(KeyCode::Char('5')), &[], false);
        let _ = st.on_key(key(KeyCode::Down), &[], false);
        let (_, eff) = st.on_key(key(KeyCode::Enter), &[], false);
        assert!(st.prefs.debug && eff.contains(&Effect::SetDebug(true)));

        let _ = st.on_key(key(KeyCode::Down), &[], false);
        let (_, eff) = st.on_key(key(KeyCode::Enter), &[], false);
        assert_eq!(eff, vec![Effect::OpenConfigFolder]);

        // F2 closes the modal.
        let (dirty, eff) = st.on_key(key(KeyCode::F(2)), &[], false);
        assert!(dirty && eff.is_empty() && st.modal == view::Modal::None);
    }

    #[test]
    fn proc_detail_enter_command_anticheat_and_hidden_columns() {
        let mut st = view::State::new(1000);
        st.set_tab(view::Tab::Processes);
        st.procs = Some(Arc::new(Ok(vec![
            crate::model::Proc {
                pid: 100,
                parent: 4,
                name: "app.exe".into(),
                create: 10,
                cpu: 15.0,
                mem: 1024,
                ..Default::default()
            },
            crate::model::Proc {
                pid: 4,
                parent: 0,
                name: "System".into(),
                create: 1,
                cpu: 1.0,
                ..Default::default()
            },
        ])));

        // Enter on Processes tab opens docked ProcDetail and requests kernel image path + sockets (no handles).
        let (dirty, eff) = st.on_key(key(KeyCode::Enter), &[], false);
        assert!(dirty && st.proc_detail.is_some() && st.modal == view::Modal::None);
        assert!(matches!(
            eff.as_slice(),
            [Effect::ReadProcPath(t1), Effect::ReadProcConns(t2)]
                if t1.pid == 100 && t1.name == "app.exe" && t1.create == 10 && t2 == t1
        ));

        // Up/Down stay ignored while ProcDetail is open so focus stays pinned on the opened PID.
        let (dirty, eff) = st.on_key(key(KeyCode::Down), &[], false);
        assert!(!dirty && eff.is_empty() && st.proc_detail.is_some());

        // Pressing `r` inside ProcDetail refreshes socket endpoints without closing the drawer.
        let target = crate::collect::proc_ctl::ProcTarget {
            pid: 100,
            name: "app.exe".into(),
            create: 10,
        };
        st.finish_proc_conns(&target, Ok(Vec::new()));
        let (dirty, eff) = st.on_key(key(KeyCode::Char('r')), &[], false);
        assert!(dirty && matches!(eff.as_slice(), [Effect::ReadProcConns(t)] if t.pid == 100));
        assert!(matches!(
            st.proc_detail.as_deref(),
            Some(ui) if matches!(ui.conns, view::DetailConns::Loading)
        ));

        // Pressing `c` without RTSS hooked list skips safely without emitting ReadProcCommand.
        let (dirty, eff) = st.on_key(key(KeyCode::Char('c')), &[], false);
        assert!(dirty && eff.is_empty());
        assert!(matches!(
            st.proc_detail.as_deref(),
            Some(ui) if matches!(
                ui.command,
                view::DetailCmd::Ready(Err(crate::model::Missing::Neutral(_)))
            )
        ));

        // Pressing `y` inside ProcDetail copies path (or command line once loaded, else name).
        let (_, eff) = st.on_key(key(KeyCode::Char('y')), &[], false);
        assert!(matches!(
            eff.as_slice(),
            [Effect::CopyClipboard { text, label: "name" }] if text == "app.exe"
        ));
        st.finish_proc_path(&target, Ok(r"C:\Tools\app.exe".into()), None, None);
        let (_, eff) = st.on_key(key(KeyCode::Char('y')), &[], false);
        assert!(matches!(
            eff.as_slice(),
            [Effect::CopyClipboard { text, label: "path" }] if text == r"C:\Tools\app.exe"
        ));
        st.finish_proc_command(&target, Ok(r#""C:\Tools\app.exe" --flag"#.into()));
        let (_, eff) = st.on_key(key(KeyCode::Char('y')), &[], false);
        assert!(matches!(
            eff.as_slice(),
            [Effect::CopyClipboard { text, label: "command line" }] if text.contains("--flag")
        ));

        // Pressing `o` inside ProcDetail emits OpenLocation without closing the drawer.
        let (_, eff) = st.on_key(key(KeyCode::Char('o')), &[], false);
        assert!(matches!(eff.as_slice(), [Effect::OpenLocation(t)] if t.pid == 100));
        assert!(st.proc_detail.is_some());

        // Enter closes ProcDetail too (same as Esc).
        let (dirty, _) = st.on_key(key(KeyCode::Enter), &[], false);
        assert!(dirty && st.proc_detail.is_none());

        // Re-open and close with Esc.
        let _ = st.on_key(key(KeyCode::Enter), &[], false);
        assert!(st.proc_detail.is_some());
        let _ = st.on_key(key(KeyCode::Esc), &[], false);
        assert!(st.proc_detail.is_none());

        // Re-open and switch tabs -> drawer closes cleanly.
        let _ = st.on_key(key(KeyCode::Enter), &[], false);
        assert!(st.proc_detail.is_some());
        let _ = st.on_key(key(KeyCode::Char('3')), &[], false);
        assert_eq!(st.tab, view::Tab::Gpu);
        assert!(st.proc_detail.is_none());
        st.set_tab(view::Tab::Processes);

        // Hiding User, Disk, Conns, and Path columns skips them when cycling sort with
        // Left/Right.
        st.prefs.proc_user_col = false;
        st.prefs.proc_disk_col = false;
        st.prefs.proc_conns_col = false;
        st.prefs.proc_net_cols = false;
        st.prefs.proc_path_col = false;
        st.proc_table.sort = view::ProcCol::Name;
        let _ = st.on_key(key(KeyCode::Right), &[], false);
        assert_eq!(st.proc_table.sort, view::ProcCol::Cpu);
        st.proc_table.sort = view::ProcCol::Handles;
        let _ = st.on_key(key(KeyCode::Right), &[], false);
        assert_eq!(st.proc_table.sort, view::ProcCol::Read);
        st.proc_table.sort = view::ProcCol::Write;
        let _ = st.on_key(key(KeyCode::Right), &[], false);
        assert_eq!(st.proc_table.sort, view::ProcCol::Pid);
        st.prefs.proc_net_cols = true;
        st.proc_table.sort = view::ProcCol::Write;
        for want in [
            view::ProcCol::NetIn,
            view::ProcCol::NetOut,
            view::ProcCol::Pid,
        ] {
            let _ = st.on_key(key(KeyCode::Right), &[], false);
            assert_eq!(st.proc_table.sort, want);
        }
        st.prefs.proc_net_cols = false;
        st.prefs.proc_conns_col = true;
        st.proc_table.sort = view::ProcCol::Write;
        let _ = st.on_key(key(KeyCode::Right), &[], false);
        assert_eq!(st.proc_table.sort, view::ProcCol::Conns);
        st.prefs.proc_path_col = true;
        let _ = st.on_key(key(KeyCode::Right), &[], false);
        assert_eq!(st.proc_table.sort, view::ProcCol::Path);
    }

    /// The global shortcuts do the same with a detail drawer docked and without one; the keys of
    /// the tab behind the drawer do nothing.
    #[test]
    fn drawers_keep_the_global_shortcuts_and_block_the_tab_keys() {
        let open = |tab: view::Tab, drawer: bool| {
            let mut st = view::State::new(1000);
            st.set_tab(tab);
            let p = crate::model::Proc {
                pid: 4242,
                name: "app.exe".into(),
                create: 77,
                ..Default::default()
            };
            let g = crate::model::GpuProc {
                pid: 4242,
                name: "app.exe".into(),
                local: 0,
                non_local: 0,
                committed: 0,
                paged_override: None,
                engines: Ok(Vec::new()),
            };
            st.procs = Some(Arc::new(Ok(vec![p])));
            st.gpu_procs = Some(Arc::new(Ok(vec![g])));
            if drawer {
                let _ = st.on_key(key(KeyCode::Enter), &[], false);
                assert!(st.proc_detail.is_some() || st.gpu_detail.is_some());
            }
            st
        };
        let seen = |st: &view::State| (st.tab, st.paused, st.prefs.clone(), st.modal.clone());
        for tab in [view::Tab::Processes, view::Tab::Gpu] {
            let keys = "12345?p +-=_qQP".chars().map(KeyCode::Char);
            for code in keys.chain([KeyCode::Tab, KeyCode::BackTab, KeyCode::F(2)]) {
                let (mut root, mut docked) = (open(tab, false), open(tab, true));
                let untouched = seen(&docked);
                let a = root.on_key(key(code), &[], false);
                let b = docked.on_key(key(code), &[], false);
                assert_eq!(format!("{a:?}"), format!("{b:?}"), "{tab:?} {code:?}");
                assert!(seen(&root) == seen(&docked), "{tab:?} {code:?}");
                assert!(
                    a.1.contains(&Effect::Quit)
                        || seen(&docked) != untouched
                        || code == KeyCode::Char(if tab == view::Tab::Gpu { '3' } else { '2' })
                );
            }
            for code in [
                KeyCode::Char('/'),
                KeyCode::Char('e'),
                KeyCode::Char('g'),
                KeyCode::Char('z'),
                KeyCode::Char('f'),
                KeyCode::Char('i'),
                KeyCode::Delete,
                KeyCode::Down,
                KeyCode::Right,
            ] {
                let mut st = open(tab, true);
                let untouched = seen(&st);
                let (dirty, eff) = st.on_key(key(code), &[], false);
                assert!(!dirty && eff.is_empty(), "{tab:?} {code:?}: {eff:?}");
                assert!(seen(&st) == untouched, "{tab:?} {code:?}");
            }
        }
    }

    #[test]
    fn gpu_detail_drawer_lifecycle_and_anticheat() {
        let mut st = view::State::new(1000);
        st.set_tab(view::Tab::Gpu);
        st.procs = Some(Arc::new(Ok(vec![crate::model::Proc {
            pid: 4242,
            parent: 4,
            name: "deadlock.exe".into(),
            create: 77,
            cpu: 31.2,
            mem: 6 << 30,
            ..Default::default()
        }])));
        st.gpu_procs = Some(Arc::new(Ok(vec![crate::model::GpuProc {
            pid: 4242,
            name: "deadlock.exe".into(),
            local: 5 << 30,
            non_local: 140 << 20,
            committed: (5 << 30) + (320 << 20),
            paged_override: None,
            engines: Ok(vec![("3D".into(), 94.2), ("Copy".into(), 2.1)]),
        }])));

        // Enter on GPU tab opens docked GpuDetail drawer with zero process handles (path only, NO RunRuntimes).
        let (dirty, eff) = st.on_key(key(KeyCode::Enter), &[], false);
        assert!(dirty && st.gpu_detail.is_some() && st.modal == view::Modal::None);
        assert!(matches!(
            eff.as_slice(),
            [Effect::ReadProcPath(t)] if t.pid == 4242 && t.name == "deadlock.exe" && t.create == 77
        ));

        // Up/Down stay ignored while GpuDetail is open so focus stays pinned.
        let (dirty, eff) = st.on_key(key(KeyCode::Down), &[], false);
        assert!(!dirty && eff.is_empty() && st.gpu_detail.is_some());

        // Pressing `r` without RTSS hooked list refuses safely (ADR 0004) without emitting RunRuntimes.
        let (dirty, eff) = st.on_key(key(KeyCode::Char('r')), &[], false);
        assert!(dirty && eff.is_empty());
        assert!(matches!(
            st.runtimes.get(&4242),
            Some((n, view::RuntimeStatus::Ready(Err(crate::model::Missing::Neutral(_))))) if n == "deadlock.exe"
        ));

        // Pressing `y` copies name before path resolves, then path once resolved.
        let (_, eff) = st.on_key(key(KeyCode::Char('y')), &[], false);
        assert!(matches!(
            eff.as_slice(),
            [Effect::CopyClipboard { text, label: "name" }] if text == "deadlock.exe"
        ));
        let target = crate::collect::proc_ctl::ProcTarget {
            pid: 4242,
            name: "deadlock.exe".into(),
            create: 77,
        };
        st.finish_proc_path(&target, Ok(r"D:\Games\deadlock.exe".into()), None, None);
        let (_, eff) = st.on_key(key(KeyCode::Char('y')), &[], false);
        assert!(matches!(
            eff.as_slice(),
            [Effect::CopyClipboard { text, label: "path" }] if text == r"D:\Games\deadlock.exe"
        ));

        // Pressing `o` emits OpenLocation without closing the drawer.
        let (_, eff) = st.on_key(key(KeyCode::Char('o')), &[], false);
        assert!(matches!(eff.as_slice(), [Effect::OpenLocation(t)] if t.pid == 4242));
        assert!(st.gpu_detail.is_some());

        // Enter closes the drawer; re-open and Esc closes; re-open and tab switch closes.
        let (dirty, _) = st.on_key(key(KeyCode::Enter), &[], false);
        assert!(dirty && st.gpu_detail.is_none());
        let _ = st.on_key(key(KeyCode::Enter), &[], false);
        assert!(st.gpu_detail.is_some());
        let _ = st.on_key(key(KeyCode::Esc), &[], false);
        assert!(st.gpu_detail.is_none());
        let _ = st.on_key(key(KeyCode::Enter), &[], false);
        assert!(st.gpu_detail.is_some());
        let _ = st.on_key(key(KeyCode::Char('1')), &[], false);
        assert_eq!(st.tab, view::Tab::Overview);
        assert!(st.gpu_detail.is_none());
    }
}
