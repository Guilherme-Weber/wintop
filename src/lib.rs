//! wintop: monitor de sistema em terminal para Windows.
//!
//! Sem argumentos: o motor (threads rápida, lenta e do RTSS) e a TUI. `--check`: coleta duas
//! vezes e mostra o estado de cada métrica (só diagnostica; roda com a TUI aberta). Ver
//! `docs/metrics.md`.

// `unsafe` only in the modules that call Win32 (each carries `#[expect(unsafe_code)]`).
#![deny(unsafe_code)]

#[cfg(test)]
#[expect(
    unsafe_code,
    reason = "test-only counting allocator: GlobalAlloc is an unsafe trait"
)]
mod alloc_count;
mod catalog;
mod check;
mod collect;
mod config;
mod debug;
#[expect(
    unsafe_code,
    reason = "stop events of the collector threads (CreateEventW, SetEvent, WaitForSingleObject)"
)]
mod engine;
mod fmt;
#[cfg(test)]
mod fuzz;
mod i18n;
mod install;
#[expect(
    unsafe_code,
    reason = "single-instance mutex in a private namespace with an Administrators boundary"
)]
mod instance;
mod model;
#[expect(
    unsafe_code,
    reason = "PDH queries (PdhAddEnglishCounterW and the counter buffers)"
)]
mod pdh;
#[expect(
    unsafe_code,
    reason = "read-only views of third-party Shared Memory (MapViewOfFile, VirtualQuery)"
)]
mod shm;
#[expect(
    unsafe_code,
    reason = "portable Windows Terminal host-window hardening (parent PID, system menu, maximize)"
)]
pub mod terminal;
mod ui;
#[expect(unsafe_code, reason = "WinHTTP transport of the signed self-updater")]
mod update;
#[expect(
    unsafe_code,
    reason = "checked user files: handles, final path and atomic replace through Win32"
)]
mod userfile;
#[expect(
    unsafe_code,
    reason = "shared Win32 helpers (registry, handles, session, buffers)"
)]
mod win;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, SetConsoleCtrlHandler,
};
use windows::core::BOOL;

/// Pedido de parada (Ctrl+C, Ctrl+Break ou fechar a janela do console). Só o sinal, sem dados
/// associados: `Relaxed` basta.
static STOP: AtomicBool = AtomicBool::new(false);
/// Parada concluída (motor encerrado): o handler do fechamento da janela pode retornar.
/// `Release` ao marcar e `Acquire` ao ler: o que a parada fez fica visível para o handler.
static DONE: AtomicBool = AtomicBool::new(false);
/// O Windows dá ~5 s ao handler do fechamento antes de encerrar o processo.
const CLOSE_WAIT: Duration = Duration::from_millis(4500);

/// Roda numa thread criada pelo Windows: só marca a parada; o laço principal encerra o motor
/// (as threads de coleta terminam e os handles são fechados) e sai de `run`.
#[expect(
    unsafe_code,
    reason = "console control handler called by Windows (PHANDLER_ROUTINE)"
)]
unsafe extern "system" fn on_console_event(kind: u32) -> BOOL {
    std::panic::catch_unwind(|| {
        if matches!(kind, CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT) {
            STOP.store(true, Ordering::Relaxed);
            // Ao fechar a janela o Windows encerra o processo quando o handler retorna: espera a
            // parada terminar de fato (motor encerrado), até o limite que o Windows concede.
            if kind == CTRL_CLOSE_EVENT {
                let t = std::time::Instant::now();
                while !DONE.load(Ordering::Acquire) && t.elapsed() < CLOSE_WAIT {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            BOOL(1)
        } else {
            BOOL(0)
        }
    })
    .unwrap_or(BOOL(0))
}

const HELP: &str = "\
usage: wintop [option]

  (no option)   open the monitor (+/- change the refresh interval, q quits); the
                first run of a copy that is not installed asks whether to install
                it or run it portable from its folder
  --check       collect twice and show the status of every metric
                (--check --json: the same report as a JSON object)
  --install     copy to Program Files and add a Start menu shortcut that opens
                wintop elevated without the UAC prompt (scheduled task)
  --uninstall   remove the scheduled task, the shortcut and the installed copy
  --version     print the version
  --help        show this help";

pub fn run() {
    win::harden_dll_search();
    let arg = std::env::args().nth(1);
    match arg.as_deref() {
        Some("--version" | "-V") => {
            println!("wintop {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Some("--help" | "-h") => {
            println!("{HELP}");
            return;
        }
        Some(cmd @ ("--install" | "--uninstall")) => {
            let r = if cmd == "--install" {
                install::install()
            } else {
                install::uninstall(std::env::args().any(|a| a == "--prompt"))
            };
            if let Err(e) = r {
                eprintln!("wintop {cmd}: {e}");
                std::process::exit(1);
            }
            return;
        }
        Some("--check") | None => {}
        Some(other) => {
            eprintln!("unknown option: {other}\n\n{HELP}");
            std::process::exit(2);
        }
    }

    // Cópia portátil: o config fica ao lado do exe (vale também para o --check).
    let mode = install::mode();
    if let install::Mode::Portable(d) = &mode {
        config::set_portable(d.clone());
    }
    // O --check só diagnostica (não cria o pipe nem inicia o RTSS): roda com a TUI aberta.
    if arg.is_some() {
        let json = match std::env::args().nth(2).as_deref() {
            None => false,
            Some("--json") => true,
            Some(other) => {
                eprintln!("unknown option for --check: {other}\n\n{HELP}");
                std::process::exit(2);
            }
        };
        std::process::exit(check::run(json));
    }
    // Instância única antes da pergunta da primeira abertura: com outro wintop aberto, nada é
    // perguntado (a escolha se perderia, e a instalação abriria uma cópia que fecharia na hora).
    let instance = match instance::acquire() {
        Ok(guard) => guard,
        Err(instance::Error::AlreadyRunning) => {
            if !terminal::focus_existing_portable_window() {
                eprintln!("wintop is already running in this session.");
            }
            std::process::exit(1);
        }
        Err(instance::Error::Os(e)) => {
            eprintln!("Failed to check for a running instance: {e}");
            std::process::exit(1);
        }
    };
    // Interactive TUI opened in `conhost` (e.g. double-clicking `wintop.exe`): hand off to our
    // bundled portable Windows Terminal so the TUI never stays on `conhost` (ADR 0009).
    let instance = if terminal::should_relaunch_here() {
        drop(instance);
        if terminal::relaunch_in_portable(&mode).is_ok() {
            return;
        }
        // Relaunch failed: re-acquire instance lock and continue in the current console.
        match instance::acquire() {
            Ok(g) => g,
            Err(_) => std::process::exit(1),
        }
    } else {
        instance
    };
    // Primeira abertura de uma cópia que não está instalada nem marcada como portátil: pergunta
    // (só com um console de verdade; com a entrada redirecionada, segue como antes, com o config
    // em %APPDATA%).
    let mode = match mode {
        install::Mode::Undecided(dir) if std::io::IsTerminal::is_terminal(&std::io::stdin()) => {
            match update::ask_first_run(&dir) {
                update::Choice::Quit => return,
                update::Choice::Install => {
                    // A cópia instalada abre pela tarefa e precisa da instância livre.
                    drop(instance);
                    first_install();
                    return;
                }
                update::Choice::Portable => {
                    config::set_portable(dir.clone());
                    install::Mode::Portable(dir)
                }
            }
        }
        m => m,
    };
    // Sobras de uma troca anterior (o exe antigo, que estava em uso).
    install::remove_stale_old(&mode);
    // A wintop killed with the network columns on screen leaves its ETW session running.
    collect::net_trace::stop_leftover();

    if let ui::Outcome::Restart(pending) = run_ui(&mode) {
        // Versão nova no lugar: a instância é liberada e o exe novo abre neste mesmo console
        // (herda a elevação). Este processo só espera por ele, para quem abriu o wintop (um
        // shell) não retomar o console no meio.
        drop(instance);
        let exe = pending.exe().to_path_buf();
        match pending.relaunch() {
            Ok(s) => std::process::exit(s.code().unwrap_or(0)),
            Err(e) => {
                eprintln!("wintop: could not start {}: {e}", exe.display());
                std::process::exit(1);
            }
        }
    }
}

/// "Install" na primeira abertura: `--install` e abre a cópia instalada pela tarefa (elevada,
/// sem UAC). Erros ficam na tela até Enter (a janela aberta pelo duplo clique fecharia junto).
fn first_install() {
    println!();
    if let Err(e) = install::install() {
        eprintln!("wintop: install failed: {e}");
        update::pause();
        std::process::exit(1);
    }
    match install::run_task() {
        Ok(()) => println!(
            "
Opening the installed copy (Start menu: wintop)..."
        ),
        Err(e) => {
            eprintln!("wintop: installed, but could not open it: {e}");
            update::pause();
        }
    }
}

/// Interface: motor + TUI até `q`, Esc, Ctrl+C, Ctrl+Break ou fechar a janela (ou até a
/// atualização aceita ser aplicada: `Outcome::Restart`).
#[expect(
    unsafe_code,
    reason = "installs the console control handler (SetConsoleCtrlHandler)"
)]
fn run_ui(mode: &install::Mode) -> ui::Outcome {
    // Ctrl+C pode chegar desligado, herdado de quem abriu o wintop (processo criado com
    // CREATE_NEW_PROCESS_GROUP ou que ignorava Ctrl+C): (NULL, FALSE) restaura o padrão.
    // SAFETY: sem handler; só reativa o processamento normal do Ctrl+C neste processo.
    let _ = unsafe { SetConsoleCtrlHandler(None, false) };
    // SAFETY: função estática com a assinatura de PHANDLER_ROUTINE.
    if let Err(e) = unsafe { SetConsoleCtrlHandler(Some(on_console_event), true) } {
        eprintln!("warning: SetConsoleCtrlHandler: {e}");
    }
    if STOP.load(Ordering::Relaxed) {
        DONE.store(true, Ordering::Release);
        return ui::Outcome::Quit;
    }
    // O motor é iniciado dentro da TUI, depois do terminal e do panic hook prontos, e parado
    // antes de o terminal ser restaurado.
    // Configuração do usuário: intervalo, tema, pool e ignorados do RTSS (erro = padrões e aviso
    // na tela; nunca impede de abrir).
    let cfg = config::Store::load_home(true);
    debug::set_enabled(cfg.config().prefs.debug);
    for w in cfg.warnings() {
        debug::log("config", w);
    }
    ui::theme::set(ui::theme::build_with_no_color(
        &cfg.config().prefs.theme,
        &cfg.config().colors,
        ui::theme::no_color(),
    ));
    let interval = cfg.config().prefs.interval_ms;
    let ignored = cfg.config().rtss_ignored.clone();
    // Versão nova: consultada numa thread (a TUI pergunta quando a resposta chegar).
    let updates = cfg.config().prefs.check_updates.then(|| ui::UpdateCtx {
        rx: update::spawn_check(),
        mode: mode.clone(),
    });
    let result = ui::run(
        move || engine::Engine::start_with(interval, ignored),
        &STOP,
        cfg,
        updates.as_ref(),
    );
    DONE.store(true, Ordering::Release);
    match result {
        Ok(o) => o,
        Err(e) => {
            eprintln!("wintop: terminal error: {e}");
            std::process::exit(1);
        }
    }
}
