//! Controlador puro da interface: traduz teclas, mouse, colagem e coletas em mutações do
//! [`State`] e [`Effect`]s para o laço de eventos executar no sistema.

use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use super::gpu_detail::GpuDetailUi;
use super::options_modal::{OptionsFocus, OptionsSection, OptionsUi, apply_item};
use super::proc_detail::ProcDetailUi;
use super::table::{TableInput, TableOps};
use super::{ApplyScope, Modal, ModalHit, Prefs, RuntimeJob, SensorsView, State, Tab, UpdateUi};
use crate::collect::proc_ctl::{Priority, ProcTarget};
use crate::config::Config;
use crate::engine::{Engine, STEP_MS, Seen, clamp_interval};
use crate::ui::theme;

/// What decides which lines the game box shows and the VRAM legend's game category: when it
/// changes on an FPS tick, the Sixel graphs move.
#[derive(PartialEq)]
struct GameLayout {
    fps_present: bool,
    rtss_failed: bool,
    etw_failed: bool,
    pipe_failed: bool,
    /// Game PID, frame gen, CPU busy/wait, render latency, FPS error, resolution error.
    game: Option<(u32, bool, bool, bool, bool, bool)>,
}

impl GameLayout {
    fn of(fps: Option<&crate::model::Fps>) -> Self {
        use crate::model::Missing;
        Self {
            fps_present: fps.is_some(),
            rtss_failed: fps.is_some_and(|f| matches!(f.rtss, Err(Missing::Fail(_)))),
            etw_failed: fps.is_some_and(|f| matches!(f.etw, Err(Missing::Fail(_)))),
            pipe_failed: fps.is_some_and(|f| matches!(f.pipe, Err(Missing::Fail(_)))),
            game: fps.and_then(|f| f.game.as_ref().ok()).map(|g| {
                (
                    g.pid,
                    g.framegen.is_some(),
                    g.cpu_time.is_some(),
                    g.render_latency_ms.is_some(),
                    g.fps.is_err(),
                    g.resolution.is_err(),
                )
            }),
        }
    }
}

/// Ações com efeito externo pedidas pelo controlador puro da interface.
#[derive(Debug, PartialEq)]
pub(in crate::ui) enum Effect {
    Quit,
    SetInterval(u64),
    SetView(crate::model::View),
    SetTheme {
        name: String,
        colors: Vec<(String, String)>,
        honor_no_color: bool,
    },
    SetMouse(bool),
    SetDebug(bool),
    SetLanguage(crate::i18n::Lang),
    SetGraphSymbols(crate::ui::glyphs::Symbols),
    SetRtssIgnored(Vec<String>),
    SaveConfig,
    OpenConfigFolder,
    EndProcess {
        pid: u32,
        name: String,
        create: u64,
    },
    OpenAffinity {
        targets: Vec<ProcTarget>,
        has_smt: bool,
    },
    ApplyAffinity {
        targets: Vec<ProcTarget>,
        mask: u64,
        selected_cpus: u32,
        total_cpus: u32,
    },
    OpenPriority {
        targets: Vec<ProcTarget>,
    },
    OpenLocation(ProcTarget),
    ReadProcPath(ProcTarget),
    ReadProcConns(ProcTarget),
    ReadProcCommand {
        target: ProcTarget,
        hooked: Vec<u32>,
    },
    ApplyPriority {
        targets: Vec<ProcTarget>,
        priority: Priority,
    },
    RunRuntimes(RuntimeJob),
    StartUpdate(String),
    CopyClipboard {
        text: String,
        label: &'static str,
    },
    LogConfigWarnings(Vec<String>),
}

/// Tecla de atalho em minúscula (Caps Lock ligado não desliga `q`, `t`, `j`/`k`, Ctrl+C...).
fn lower(code: KeyCode) -> KeyCode {
    match code {
        KeyCode::Char(c) => KeyCode::Char(c.to_ascii_lowercase()),
        c => c,
    }
}

fn is_bidi_override(c: char) -> bool {
    matches!(
        c,
        '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Insere `c` no filtro se houver espaço e não for caractere de controle nem bidirecional.
fn push_filter_char(filter: &mut String, c: char) -> bool {
    if filter.chars().count() >= 64 || c.is_control() || is_bidi_override(c) {
        return false;
    }
    filter.push(c);
    true
}

impl State {
    /// Abre a oferta de atualização somente quando nenhum outro modal captura o teclado.
    pub(in crate::ui) fn on_update_offer(&mut self, version: String) -> bool {
        if matches!(self.modal, Modal::None) {
            self.modal = Modal::Update(UpdateUi::Offer(version));
            true
        } else {
            false
        }
    }

    /// Controlador puro de teclado: altera `self` e devolve `(redesenhar, efeitos)`. Gravar o
    /// config, trocar intervalo, tema e a visão do motor saem da comparação das preferências e
    /// da aba (`derive_effects`), não de cada tecla.
    pub(in crate::ui) fn on_key(
        &mut self,
        k: KeyEvent,
        colors: &[(String, String)],
        can_update: bool,
    ) -> (bool, Vec<Effect>) {
        self.derive_effects(colors, |st| st.key_action(k, can_update))
    }

    /// Texto colado (bracketed paste): entra apenas no filtro (primeira linha, sem controles nem
    /// direcionais, até 64 caracteres); fora do filtro é ignorado para não disparar atalhos.
    pub(in crate::ui) fn on_paste(&mut self, s: &str) -> bool {
        if !matches!(self.modal, Modal::Filter) {
            return false;
        }
        let first = s.split(['\r', '\n']).next().unwrap_or("");
        let mut changed = false;
        for c in first.chars() {
            if self.filter.chars().count() >= 64 {
                break;
            }
            if push_filter_char(&mut self.filter, c) {
                changed = true;
            }
        }
        changed
    }

    /// Controlador puro de mouse: na ajuda rola o texto; nos demais modais é ignorado.
    pub(in crate::ui) fn on_mouse(
        &mut self,
        m: MouseEvent,
        colors: &[(String, String)],
    ) -> (bool, Vec<Effect>) {
        self.derive_effects(colors, |st| st.mouse_action(m))
    }

    /// Sincroniza os campos do estado vindos do config (abertura e recarregamento).
    pub(in crate::ui) fn sync_config(&mut self, c: &Config, warnings: &[String], no_color: bool) {
        self.set_prefs(Prefs {
            interval_ms: clamp_interval(c.interval_ms),
            theme: theme::build_with_no_color(&c.theme, &c.colors, no_color)
                .name
                .to_string(),
            fold_pool: c.fold_pool.as_option(),
            show_game: c.show_game,
            frametime_alert_ms: c.frametime_alert_ms,
            net_bytes: c.net_bytes,
            mouse: c.mouse,
            start_maximized: c.start_maximized,
            graph_symbols: c.graph_symbols,
            color_usage_pct: c.color_usage_pct,
            language: c.language,
            check_updates: c.check_updates,
            debug: c.debug,
            proc_user_col: c.proc_user_col,
            proc_disk_col: c.proc_disk_col,
            proc_conns_col: c.proc_conns_col,
            proc_net_cols: c.proc_net_cols,
            proc_path_col: c.proc_path_col,
            graph_window: c.graph_window,
            cpu_temp_alert_c: c.cpu_temp_alert_c,
            gpu_temp_alert_c: c.gpu_temp_alert_c,
            fps_drop_alert_pct: c.fps_drop_alert_pct,
        });
        self.leave_hidden_sort();
        self.notice = warnings.first().cloned();
    }

    /// Goes back to the default order (CPU) when the Processes table is sorted by a column that
    /// was just hidden: no header would show the order, and the network and socket columns are
    /// not even collected while hidden.
    fn leave_hidden_sort(&mut self) {
        if !self.proc_table.sort.shown(self) {
            self.proc_table.sort = super::procs_tab::ProcSort::default();
            self.proc_table.reverse = false;
        }
    }

    /// Valores do config editado com o wintop aberto: atualiza o estado e devolve os efeitos.
    pub(in crate::ui) fn apply_config(
        &mut self,
        c: &Config,
        warnings: &[String],
        no_color: bool,
    ) -> Vec<Effect> {
        self.sync_config(c, warnings, no_color);
        let mut effects = vec![Effect::SetDebug(c.debug)];
        if !warnings.is_empty() {
            effects.push(Effect::LogConfigWarnings(warnings.to_vec()));
        }
        effects.extend([
            Effect::SetTheme {
                name: c.theme.clone(),
                colors: c.colors.clone(),
                honor_no_color: true,
            },
            Effect::SetInterval(self.interval_ms),
            Effect::SetLanguage(c.language),
            Effect::SetGraphSymbols(c.graph_symbols),
            Effect::SetRtssIgnored(c.rtss_ignored.clone()),
            Effect::SetMouse(c.mouse),
            // `proc_conns_col` edited in the file changes what the slow thread collects.
            Effect::SetView(self.view()),
        ]);
        effects
    }

    /// Coletas novas do motor para o estado; devolve `(redesenhar, graficos_mudaram)`.
    /// Atualizações só de texto de FPS (250 ms) pedem redesenho leve sem reenviar gráficos Sixel.
    pub(in crate::ui) fn ingest(&mut self, engine: &Engine, seen: &mut Seen) -> (bool, bool) {
        let u = engine.updates(seen);
        // Pausada, a tela fica como está: as coletas continuam, mas não entram no estado.
        if self.paused {
            return (false, false);
        }
        let overview = self.tab == Tab::Overview;
        let mut dirty = false;
        let mut graphs_dirty = false;
        if let Some(f) = u.fast {
            self.push_fast(f);
            dirty = true;
            graphs_dirty = true;
        }
        if let Some(s) = u.slow {
            self.push_slow(s);
            // Na aba Geral (temperaturas, PCIe) espera o tick; nas outras é o dado da aba.
            if !overview {
                dirty = true;
                graphs_dirty = true;
            }
        }
        if let Some(s) = u.fps {
            let before = GameLayout::of(self.fps.as_deref());
            self.push_fps(s);
            // The FPS number changes every 250 ms but only shows on the Overview (when visible);
            // the graphs only advance on the fast tick (`push_fast`), so `graphs_dirty` stays
            // false unless a game line came or went (that moves the graphs and the VRAM legend).
            dirty |= overview && !self.hide_game();
            graphs_dirty |= before != GameLayout::of(self.fps.as_deref());
        }
        (dirty, graphs_dirty)
    }

    fn derive_effects(
        &mut self,
        colors: &[(String, String)],
        action: impl FnOnce(&mut Self) -> (bool, Vec<Effect>),
    ) -> (bool, Vec<Effect>) {
        let (before, view) = (self.prefs(), self.view());
        let (dirty, mut effects) = action(self);
        self.leave_hidden_sort();
        let after = self.prefs();
        if after.interval_ms != before.interval_ms {
            effects.push(Effect::SetInterval(after.interval_ms));
        }
        if after.theme != before.theme {
            effects.push(Effect::SetTheme {
                name: after.theme.clone(),
                colors: colors.to_vec(),
                honor_no_color: false,
            });
        }
        if after.mouse != before.mouse {
            effects.push(Effect::SetMouse(after.mouse));
        }
        if after.debug != before.debug {
            effects.push(Effect::SetDebug(after.debug));
        }
        if after.language != before.language {
            effects.push(Effect::SetLanguage(after.language));
        }
        if after.graph_symbols != before.graph_symbols {
            effects.push(Effect::SetGraphSymbols(after.graph_symbols));
        }
        if self.view() != view {
            effects.push(Effect::SetView(self.view()));
        }
        if after != before {
            effects.push(Effect::SaveConfig);
        }
        (dirty, effects)
    }

    fn key_action(&mut self, k: KeyEvent, can_update: bool) -> (bool, Vec<Effect>) {
        if k.kind != KeyEventKind::Press {
            return (false, Vec::new());
        }
        let mut effects = Vec::new();
        let ctrl_c =
            lower(k.code) == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL);
        match &mut self.modal {
            // Digitando o filtro da aba Processos/GPU: as teclas vão para o texto.
            Modal::Filter => {
                let mut dirty = true;
                match k.code {
                    KeyCode::Esc => {
                        self.filter.clear();
                        self.modal = Modal::None;
                    }
                    KeyCode::Enter => self.modal = Modal::None,
                    KeyCode::Backspace => {
                        dirty = self.filter.pop().is_some();
                    }
                    _ if ctrl_c => effects.push(Effect::Quit),
                    KeyCode::Char(c) => dirty = push_filter_char(&mut self.filter, c),
                    _ => dirty = false,
                }
                return (dirty, effects);
            }
            // Versão nova: `y` baixa, confere e troca (depois reabre); qualquer outra tecla deixa
            // para a próxima abertura. Aplicando, só Ctrl+C sai.
            Modal::Update(u) => {
                if ctrl_c {
                    effects.push(Effect::Quit);
                    return (true, effects);
                }
                if let UpdateUi::Offer(v) = u {
                    if lower(k.code) == KeyCode::Char('y') && can_update {
                        let version = v.clone();
                        self.modal = Modal::Update(UpdateUi::Applying(version.clone()));
                        effects.push(Effect::StartUpdate(version));
                    } else {
                        self.modal = Modal::None;
                    }
                }
                return (true, effects);
            }
            // Confirmação de encerrar processo: só `y` encerra; qualquer outra tecla cancela.
            Modal::ConfirmEnd { .. } => {
                if ctrl_c {
                    effects.push(Effect::Quit);
                    return (true, effects);
                }
                if let Modal::ConfirmEnd { pid, name, create } = std::mem::take(&mut self.modal)
                    && lower(k.code) == KeyCode::Char('y')
                {
                    effects.push(Effect::EndProcess { pid, name, create });
                }
                return (true, effects);
            }
            // Balão de afinidade de CPU: setas/hjkl movem no grid, Espaço alterna, atalhos em
            // lote (a/c/v/e), Tab alterna processo vs árvore, Enter aplica, Esc cancela.
            Modal::Affinity(ui) => {
                if ctrl_c {
                    effects.push(Effect::Quit);
                    return (true, effects);
                }
                let mut dirty = true;
                match lower(k.code) {
                    KeyCode::Esc => self.modal = Modal::None,
                    KeyCode::Left | KeyCode::Char('h') => ui.move_cursor(-1, 0),
                    KeyCode::Right | KeyCode::Char('l') => ui.move_cursor(1, 0),
                    KeyCode::Up | KeyCode::Char('k') => ui.move_cursor(0, -1),
                    KeyCode::Down | KeyCode::Char('j') => ui.move_cursor(0, 1),
                    KeyCode::Home => ui.cursor = 0,
                    KeyCode::End => ui.cursor = ui.cpus.len().saturating_sub(1),
                    KeyCode::Char(' ') => ui.toggle_current(),
                    KeyCode::Char('a') => ui.select_all(),
                    KeyCode::Char('c') => ui.clear_all(),
                    KeyCode::Char('v' | 'i') => ui.invert(),
                    KeyCode::Char('e') if ui.has_smt => ui.select_even(),
                    KeyCode::Tab | KeyCode::BackTab => ui.toggle_scope(),
                    KeyCode::Enter => {
                        let mask = ui.mask & ui.system_mask;
                        if mask == 0 {
                            ui.warn = Some("select at least one CPU thread");
                        } else {
                            let targets = ui.active_targets().to_vec();
                            let selected_cpus = ui.selected_count();
                            let total_cpus = ui.total_count();
                            self.modal = Modal::None;
                            effects.push(Effect::ApplyAffinity {
                                targets,
                                mask,
                                selected_cpus,
                                total_cpus,
                            });
                        }
                    }
                    _ => dirty = false,
                }
                return (dirty, effects);
            }
            // Balão de prioridade: ↑↓/jk escolhem o nível, Tab alterna processo vs árvore,
            // Enter aplica (Realtime exige confirmação extra com `y`), Esc cancela.
            Modal::Priority(ui) => {
                if ctrl_c {
                    effects.push(Effect::Quit);
                    return (true, effects);
                }
                if ui.confirm_realtime {
                    if lower(k.code) == KeyCode::Char('y') {
                        let targets = ui.active_targets().to_vec();
                        let priority = ui.chosen();
                        self.modal = Modal::None;
                        effects.push(Effect::ApplyPriority { targets, priority });
                    } else {
                        ui.confirm_realtime = false;
                    }
                    return (true, effects);
                }
                let mut dirty = true;
                match lower(k.code) {
                    KeyCode::Esc => self.modal = Modal::None,
                    KeyCode::Up | KeyCode::Char('k') => {
                        ui.selected = ui.selected.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        ui.selected = (ui.selected + 1).min(Priority::ALL.len() - 1);
                    }
                    KeyCode::Home => ui.selected = 0,
                    KeyCode::End => ui.selected = Priority::ALL.len() - 1,
                    KeyCode::Tab | KeyCode::BackTab => ui.toggle_scope(),
                    KeyCode::Enter => {
                        let priority = ui.chosen();
                        if priority == Priority::Realtime {
                            ui.confirm_realtime = true;
                        } else {
                            let targets = ui.active_targets().to_vec();
                            self.modal = Modal::None;
                            effects.push(Effect::ApplyPriority { targets, priority });
                        }
                    }
                    _ => dirty = false,
                }
                return (dirty, effects);
            }
            // Options menu: Esc / F2 closes; Tab switches pane; ↑↓ navigate; ←→/Enter/Space edit.
            Modal::Options(ui) => {
                if ctrl_c {
                    effects.push(Effect::Quit);
                    return (true, effects);
                }
                let mut dirty = true;
                match lower(k.code) {
                    KeyCode::Esc | KeyCode::F(2) => self.modal = Modal::None,
                    KeyCode::Tab | KeyCode::BackTab => ui.toggle_focus(),
                    KeyCode::Up | KeyCode::Char('k') => ui.move_up(),
                    KeyCode::Down | KeyCode::Char('j') => ui.move_down(),
                    KeyCode::Char(c @ '1'..='5') => {
                        let idx = usize::from(c as u8 - b'1');
                        ui.select_section(OptionsSection::from_index(idx));
                        ui.focus = OptionsFocus::Items;
                    }
                    KeyCode::Right | KeyCode::Char('l') if ui.focus == OptionsFocus::Sections => {
                        ui.focus = OptionsFocus::Items;
                    }
                    KeyCode::Enter if ui.focus == OptionsFocus::Sections => {
                        ui.focus = OptionsFocus::Items;
                    }
                    KeyCode::Left | KeyCode::Char('h') if ui.focus == OptionsFocus::Items => {
                        if let Some(item) = ui.current_item()
                            && apply_item(self, item, -1)
                        {
                            effects.push(Effect::OpenConfigFolder);
                        }
                    }
                    KeyCode::Right | KeyCode::Char('l') if ui.focus == OptionsFocus::Items => {
                        if let Some(item) = ui.current_item()
                            && apply_item(self, item, 1)
                        {
                            effects.push(Effect::OpenConfigFolder);
                        }
                    }
                    KeyCode::Enter | KeyCode::Char(' ') if ui.focus == OptionsFocus::Items => {
                        if let Some(item) = ui.current_item()
                            && apply_item(self, item, 0)
                        {
                            effects.push(Effect::OpenConfigFolder);
                        }
                    }
                    _ => dirty = false,
                }
                return (dirty, effects);
            }
            // Ajuda aberta: setas/PgUp/PgDn/Home/End rolam; qualquer outra tecla fecha (Ctrl+C sai).
            Modal::Help { offset, max } => {
                if ctrl_c {
                    effects.push(Effect::Quit);
                } else {
                    match lower(k.code) {
                        KeyCode::Up | KeyCode::Char('k') => *offset = offset.saturating_sub(1),
                        KeyCode::Down | KeyCode::Char('j') => {
                            *offset = offset.saturating_add(1).min(*max);
                        }
                        KeyCode::PageUp => *offset = offset.saturating_sub(8),
                        KeyCode::PageDown => *offset = offset.saturating_add(8).min(*max),
                        KeyCode::Home => *offset = 0,
                        KeyCode::End => *offset = *max,
                        _ => self.modal = Modal::None,
                    }
                }
                return (true, effects);
            }
            Modal::None => {}
        }

        // Docked Process Detail drawer: keeps focus pinned on the opened process until closed
        // (`Enter`, `Esc`, `[× close]`, or switching tabs).
        if self.tab == Tab::Processes
            && let Some(ui) = &self.proc_detail
        {
            if ctrl_c {
                effects.push(Effect::Quit);
                return (true, effects);
            }
            let target = ui.target.clone();
            let copy_choice = || match (&ui.command, &ui.path) {
                (super::proc_detail::DetailCmd::Ready(Ok(cmd)), _) if !cmd.trim().is_empty() => {
                    (cmd.clone(), "command line")
                }
                (_, super::proc_detail::DetailPath::Ready(Ok(path))) if !path.trim().is_empty() => {
                    (path.clone(), "path")
                }
                _ => (ui.target.name.clone(), "name"),
            };
            let mut dirty = true;
            match lower(k.code) {
                KeyCode::Enter | KeyCode::Esc => self.proc_detail = None,
                KeyCode::Char('q') => effects.push(Effect::Quit),
                KeyCode::Char(c @ '1'..='5') => {
                    self.set_tab(match c {
                        '1' => Tab::Overview,
                        '2' => Tab::Processes,
                        '3' => Tab::Gpu,
                        '4' => Tab::Sensors,
                        _ => Tab::Events,
                    });
                }
                KeyCode::Tab => {
                    self.set_tab(Tab::Gpu);
                }
                KeyCode::BackTab => {
                    self.set_tab(Tab::Overview);
                }
                KeyCode::F(2) => self.modal = Modal::Options(OptionsUi::default()),
                KeyCode::Char('?') => self.modal = Modal::Help { offset: 0, max: 0 },
                KeyCode::Char('p' | ' ') => self.paused = !self.paused,
                KeyCode::Char('+' | '=') => {
                    self.interval_ms = clamp_interval(self.interval_ms.saturating_add(STEP_MS));
                }
                KeyCode::Char('-' | '_') => {
                    self.interval_ms = clamp_interval(self.interval_ms.saturating_sub(STEP_MS));
                }
                KeyCode::Char('o') => effects.push(Effect::OpenLocation(target)),
                KeyCode::Char('c') => {
                    if let Some((t, hooked)) = self.request_proc_command() {
                        effects.push(Effect::ReadProcCommand { target: t, hooked });
                    }
                }
                KeyCode::Char('y') => {
                    let (text, label) = copy_choice();
                    effects.push(Effect::CopyClipboard { text, label });
                }
                KeyCode::Char('a') => {
                    let targets = self.subtree_of(&target);
                    let has_smt = self.cpu_has_smt();
                    effects.push(Effect::OpenAffinity { targets, has_smt });
                }
                KeyCode::Char('n') => {
                    let targets = self.subtree_of(&target);
                    effects.push(Effect::OpenPriority { targets });
                }
                KeyCode::Char('r') => {
                    if let Some(ui) = &mut self.proc_detail {
                        ui.conns = super::proc_detail::DetailConns::Loading;
                    }
                    effects.push(Effect::ReadProcConns(target));
                }
                _ => dirty = false,
            }
            return (dirty, effects);
        }

        // Docked GPU Process Detail drawer: keeps focus pinned on the opened process until closed
        // (`Enter`, `Esc`, `[× close]`, or switching tabs).
        if self.tab == Tab::Gpu
            && let Some(ui) = &self.gpu_detail
        {
            if ctrl_c {
                effects.push(Effect::Quit);
                return (true, effects);
            }
            let target = ui.target.clone();
            let copy_choice = || match &ui.path {
                super::proc_detail::DetailPath::Ready(Ok(path)) if !path.trim().is_empty() => {
                    (path.clone(), "path")
                }
                _ => (ui.target.name.clone(), "name"),
            };
            let mut dirty = true;
            match lower(k.code) {
                KeyCode::Enter | KeyCode::Esc => self.gpu_detail = None,
                KeyCode::Char('q') => effects.push(Effect::Quit),
                KeyCode::Char(c @ '1'..='5') => {
                    self.set_tab(match c {
                        '1' => Tab::Overview,
                        '2' => Tab::Processes,
                        '3' => Tab::Gpu,
                        '4' => Tab::Sensors,
                        _ => Tab::Events,
                    });
                }
                KeyCode::Tab => {
                    self.set_tab(Tab::Sensors);
                }
                KeyCode::BackTab => {
                    self.set_tab(Tab::Processes);
                }
                KeyCode::F(2) => self.modal = Modal::Options(OptionsUi::default()),
                KeyCode::Char('?') => self.modal = Modal::Help { offset: 0, max: 0 },
                KeyCode::Char('p' | ' ') => self.paused = !self.paused,
                KeyCode::Char('+' | '=') => {
                    self.interval_ms = clamp_interval(self.interval_ms.saturating_add(STEP_MS));
                }
                KeyCode::Char('-' | '_') => {
                    self.interval_ms = clamp_interval(self.interval_ms.saturating_sub(STEP_MS));
                }
                KeyCode::Char('o') => effects.push(Effect::OpenLocation(target)),
                KeyCode::Char('y') => {
                    let (text, label) = copy_choice();
                    effects.push(Effect::CopyClipboard { text, label });
                }
                KeyCode::Char('r') => {
                    let create = (target.create > 0).then_some(target.create);
                    if let Some(job) = self.request_runtimes_for(target.pid, target.name, create) {
                        effects.push(Effect::RunRuntimes(job));
                    }
                }
                _ => dirty = false,
            }
            return (dirty, effects);
        }

        // Atalhos de letra valem com Caps Lock ligado (o filtro, acima, guarda o texto como digitado).
        let mut dirty = true;
        match lower(k.code) {
            KeyCode::Delete if self.tab == Tab::Processes => {
                if let Some(p) = self.selected_proc() {
                    self.modal = Modal::ConfirmEnd {
                        pid: p.pid,
                        name: p.name,
                        create: p.create,
                    };
                } else {
                    dirty = false;
                }
            }
            // Uma caixa ampliada (Geral) ou modo de visão dos Sensores: Esc volta ao normal.
            KeyCode::Esc if self.zoom().is_some() && self.tab == Tab::Overview => {
                self.set_zoom(None);
            }
            KeyCode::Esc if self.tab == Tab::Sensors && self.sensors_view != SensorsView::Split => {
                self.sensors_view = SensorsView::Split;
                self.sensors = super::state::SensorScroll::default();
            }
            KeyCode::Char('z') if self.tab == Tab::Overview => {
                self.cycle_zoom();
            }
            KeyCode::Char('z') if self.tab == Tab::Sensors => {
                self.cycle_sensors_view();
            }
            KeyCode::Char('f') if self.tab == Tab::Overview => {
                self.toggle_game();
            }
            KeyCode::Char('w') if self.tab == Tab::Overview => {
                self.cycle_graph_window();
            }
            KeyCode::Char('?') => {
                self.modal = Modal::Help { offset: 0, max: 0 };
            }
            KeyCode::Char('p' | ' ') => {
                self.paused = !self.paused;
            }
            // Esc with an active filter clears the filter (Esc at the clean root never quits).
            KeyCode::Esc
                if matches!(self.tab, Tab::Processes | Tab::Gpu) && !self.filter.is_empty() =>
            {
                self.filter.clear();
            }
            KeyCode::Esc => dirty = false,
            KeyCode::F(2) => {
                self.modal = Modal::Options(OptionsUi::default());
            }
            KeyCode::Char('q') => effects.push(Effect::Quit),
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                effects.push(Effect::Quit);
            }
            KeyCode::Char('+' | '=') => {
                self.interval_ms = clamp_interval(self.interval_ms.saturating_add(STEP_MS));
            }
            KeyCode::Char('-' | '_') => {
                self.interval_ms = clamp_interval(self.interval_ms.saturating_sub(STEP_MS));
            }
            KeyCode::Char('r') => {
                self.reset_session();
            }
            KeyCode::Char('g') if matches!(self.tab, Tab::Overview | Tab::Gpu) => {
                self.next_gpu();
            }
            KeyCode::Char(c @ '1'..='5') => {
                self.set_tab(match c {
                    '1' => Tab::Overview,
                    '2' => Tab::Processes,
                    '3' => Tab::Gpu,
                    '4' => Tab::Sensors,
                    _ => Tab::Events,
                });
            }
            KeyCode::Tab => {
                self.set_tab(match self.tab {
                    Tab::Overview => Tab::Processes,
                    Tab::Processes => Tab::Gpu,
                    Tab::Gpu => Tab::Sensors,
                    Tab::Sensors => Tab::Events,
                    Tab::Events => Tab::Overview,
                });
            }
            KeyCode::BackTab => {
                self.set_tab(match self.tab {
                    Tab::Overview => Tab::Events,
                    Tab::Processes => Tab::Overview,
                    Tab::Gpu => Tab::Processes,
                    Tab::Sensors => Tab::Gpu,
                    Tab::Events => Tab::Sensors,
                });
            }
            code => dirty = self.list_key(code, &mut effects),
        }
        (dirty, effects)
    }

    fn list_key(&mut self, code: KeyCode, effects: &mut Vec<Effect>) -> bool {
        if self.tab == Tab::Events {
            match code {
                KeyCode::Up | KeyCode::Char('k') => self.events_scroll.scroll_up(1),
                KeyCode::Down | KeyCode::Char('j') => self.events_scroll.scroll_down(1),
                KeyCode::PageUp => self.events_scroll.scroll_up(10),
                KeyCode::PageDown => self.events_scroll.scroll_down(10),
                KeyCode::Home => self.events_scroll.home(),
                KeyCode::End => self.events_scroll.end(),
                KeyCode::Left => {
                    self.events_filter = self.events_filter.prev();
                    self.events_scroll.home();
                }
                KeyCode::Right => {
                    self.events_filter = self.events_filter.next();
                    self.events_scroll.home();
                }
                KeyCode::Char('y') => {
                    let filter = self.events_filter;
                    let filtered: Vec<_> = self
                        .events
                        .entries()
                        .iter()
                        .rev()
                        .filter(|e| filter.matches(e.cat))
                        .collect();
                    if let Some(entry) = filtered
                        .get(self.events_scroll.offset)
                        .or_else(|| filtered.first())
                    {
                        effects.push(Effect::CopyClipboard {
                            text: super::events_tab::format_event_plain(entry),
                            label: "event",
                        });
                    } else {
                        return false;
                    }
                }
                KeyCode::Char('c') => self.clear_events(),
                _ => return false,
            }
            return true;
        }
        if self.tab == Tab::Sensors {
            match code {
                KeyCode::Up | KeyCode::Char('k') => self.sensors.scroll_up(1),
                KeyCode::Down | KeyCode::Char('j') => self.sensors.scroll_down(1),
                KeyCode::PageUp => self.sensors.scroll_up(10),
                KeyCode::PageDown => self.sensors.scroll_down(10),
                KeyCode::Home => self.sensors.home(),
                KeyCode::End => self.sensors.end(),
                _ => return false,
            }
            return true;
        }
        if let Some(input) = match code {
            KeyCode::Up | KeyCode::Char('k') => Some(TableInput::Up),
            KeyCode::Down | KeyCode::Char('j') => Some(TableInput::Down),
            KeyCode::PageUp => Some(TableInput::PageUp),
            KeyCode::PageDown => Some(TableInput::PageDown),
            KeyCode::Home => Some(TableInput::Home),
            KeyCode::End => Some(TableInput::End),
            KeyCode::Left => Some(TableInput::PrevSort),
            KeyCode::Right => Some(TableInput::NextSort),
            KeyCode::Char('i') => Some(TableInput::Invert),
            _ => None,
        } {
            let Some(t) = self.active_table_mut() else {
                return false;
            };
            t.apply(input);
            // Com vídeo unificado (`Codec`), a coluna `Dec` fica oculta: pula direto na navegação.
            if self.tab == Tab::Gpu
                && self.active_gpu_unified_video()
                && self.gpu_table.sort == super::gpu_tab::GpuSort::Decode
            {
                let step = match input {
                    TableInput::PrevSort => TableInput::PrevSort,
                    _ => TableInput::NextSort,
                };
                self.gpu_table.apply(step);
            }
            // Skip hidden optional columns when cycling the sort on the Processes tab.
            if self.tab == Tab::Processes {
                let step = match input {
                    TableInput::PrevSort => TableInput::PrevSort,
                    _ => TableInput::NextSort,
                };
                // Bounded by the number of columns; `Name` is never hidden.
                for _ in 0..<super::procs_tab::ProcSort as super::table::SortCol>::ALL.len() {
                    if self.proc_table.sort.shown(self) {
                        break;
                    }
                    self.proc_table.apply(step);
                }
            }
            return true;
        }
        match code {
            KeyCode::Enter if self.tab == Tab::Processes => {
                let Some(p) = self.selected_proc() else {
                    return false;
                };
                let parent = self.parent_name_of(&p);
                let target = ProcTarget::from(&p);
                self.proc_detail = Some(Box::new(ProcDetailUi::new(p, parent)));
                effects.push(Effect::ReadProcPath(target.clone()));
                effects.push(Effect::ReadProcConns(target));
            }
            KeyCode::Char('e') if self.tab == Tab::Processes => self.proc_tree = !self.proc_tree,
            KeyCode::Char('a') if self.tab == Tab::Processes => {
                if let Some(targets) = self.selected_proc_tree() {
                    effects.push(Effect::OpenAffinity {
                        targets,
                        has_smt: self.cpu_has_smt(),
                    });
                } else {
                    return false;
                }
            }
            KeyCode::Char('n') if self.tab == Tab::Processes => {
                if let Some(targets) = self.selected_proc_tree() {
                    effects.push(Effect::OpenPriority { targets });
                } else {
                    return false;
                }
            }
            KeyCode::Char('o') if self.tab == Tab::Processes => {
                let Some(p) = self.selected_proc() else {
                    return false;
                };
                effects.push(Effect::OpenLocation(ProcTarget::from(&p)));
            }
            // The filter (name or PID) applies to the lists of both tabs.
            KeyCode::Char('/') if matches!(self.tab, Tab::Processes | Tab::Gpu) => {
                self.modal = Modal::Filter;
            }
            // Docked GPU Process Detail drawer: opens with zero process handles (ADR 0004);
            // runtime module inspection happens on demand via `r` inside the drawer.
            KeyCode::Enter if self.tab == Tab::Gpu => {
                let Some(gp) = self.selected_gpu_proc() else {
                    return false;
                };
                let proc_snap = self.proc_by_pid(gp.pid);
                let category = self.gpu_proc_category(gp.pid, &gp.name);
                let vram_total = self.active_gpu_vram_total();
                let ui = GpuDetailUi::new(gp, proc_snap, category, vram_total);
                let target = ui.target.clone();
                self.gpu_detail = Some(Box::new(ui));
                effects.push(Effect::ReadProcPath(target));
            }
            _ => return false,
        }
        true
    }

    fn mouse_action(&mut self, m: MouseEvent) -> (bool, Vec<Effect>) {
        if let Modal::Help { offset, max } = &mut self.modal {
            let moved = match m.kind {
                MouseEventKind::ScrollUp => {
                    let next = offset.saturating_sub(3);
                    let changed = next != *offset;
                    *offset = next;
                    changed
                }
                MouseEventKind::ScrollDown => {
                    let next = offset.saturating_add(3).min(*max);
                    let changed = next != *offset;
                    *offset = next;
                    changed
                }
                _ => false,
            };
            return (moved, Vec::new());
        }
        if let Modal::Affinity(ui) = &mut self.modal {
            if matches!(m.kind, MouseEventKind::Down(MouseButton::Left))
                && let Some(ModalHit::Affinity {
                    scope_single,
                    scope_tree,
                    cells,
                }) = &self.hits.modal
            {
                let in_rect = |r: ratatui::layout::Rect| {
                    (r.x..r.x + r.width).contains(&m.column)
                        && (r.y..r.y + r.height).contains(&m.row)
                };
                if scope_single.is_some_and(in_rect) {
                    ui.scope = ApplyScope::Single;
                    return (true, Vec::new());
                }
                if scope_tree.is_some_and(in_rect) && ui.targets.len() > 1 {
                    ui.scope = ApplyScope::Tree;
                    return (true, Vec::new());
                }
                if let Some(&(_, idx)) = cells.iter().find(|(r, _)| in_rect(*r)) {
                    ui.toggle_idx(idx);
                    return (true, Vec::new());
                }
            }
            return (false, Vec::new());
        }
        if let Modal::Priority(ui) = &mut self.modal {
            if matches!(m.kind, MouseEventKind::Down(MouseButton::Left))
                && !ui.confirm_realtime
                && let Some(ModalHit::Priority {
                    scope_single,
                    scope_tree,
                    rows,
                }) = &self.hits.modal
            {
                let in_rect = |r: ratatui::layout::Rect| {
                    (r.x..r.x + r.width).contains(&m.column)
                        && (r.y..r.y + r.height).contains(&m.row)
                };
                if scope_single.is_some_and(in_rect) {
                    ui.scope = ApplyScope::Single;
                    return (true, Vec::new());
                }
                if scope_tree.is_some_and(in_rect) && ui.targets.len() > 1 {
                    ui.scope = ApplyScope::Tree;
                    return (true, Vec::new());
                }
                if let Some(&(_, idx)) = rows.iter().find(|(r, _)| in_rect(*r)) {
                    ui.selected = idx;
                    return (true, Vec::new());
                }
            }
            return (false, Vec::new());
        }
        if let Modal::Options(ui) = &mut self.modal {
            match m.kind {
                MouseEventKind::ScrollUp => {
                    ui.move_up();
                    return (true, Vec::new());
                }
                MouseEventKind::ScrollDown => {
                    ui.move_down();
                    return (true, Vec::new());
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    // Clicking `[F2 Options]` again on row 0 closes the menu.
                    if m.row == 0
                        && self
                            .hits
                            .options_btn
                            .is_some_and(|(a, b)| (a..b).contains(&m.column))
                    {
                        self.modal = Modal::None;
                        return (true, Vec::new());
                    }
                    let in_rect = |r: ratatui::layout::Rect| {
                        (r.x..r.x + r.width).contains(&m.column)
                            && (r.y..r.y + r.height).contains(&m.row)
                    };
                    if let Some(ModalHit::Options { sections, items }) = &self.hits.modal {
                        if let Some(&(_, sec)) = sections.iter().find(|(r, _)| in_rect(*r)) {
                            ui.select_section(sec);
                            ui.focus = OptionsFocus::Items;
                            return (true, Vec::new());
                        }
                        if let Some(hit) = items.iter().find(|h| in_rect(h.row)) {
                            let idx = hit.idx;
                            let dir = if hit.prev.is_some_and(in_rect) {
                                -1
                            } else if hit.next.is_some_and(in_rect) {
                                1
                            } else {
                                0
                            };
                            ui.focus = OptionsFocus::Items;
                            ui.row = idx;
                            let item = ui.section.items().get(idx).copied();
                            let mut effects = Vec::new();
                            if let Some(it) = item
                                && apply_item(self, it, dir)
                            {
                                effects.push(Effect::OpenConfigFolder);
                            }
                            return (true, effects);
                        }
                    }
                }
                _ => {}
            }
            return (false, Vec::new());
        }
        if !matches!(self.modal, Modal::None) {
            return (false, Vec::new());
        }
        if self.tab == Tab::Processes
            && let Some(ui) = &self.proc_detail
        {
            if matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
                if m.row == 0
                    && self
                        .hits
                        .options_btn
                        .is_some_and(|(a, b)| (a..b).contains(&m.column))
                {
                    self.modal = Modal::Options(OptionsUi::default());
                    return (true, Vec::new());
                }
                if let Some(&(_, _, t)) = self
                    .hits
                    .tabs
                    .iter()
                    .find(|(a, b, _)| m.row == 0 && (*a..*b).contains(&m.column))
                {
                    self.set_tab(t);
                    return (true, Vec::new());
                }
                if let Some(hit) = &self.hits.proc_detail {
                    let in_rect = |r: ratatui::layout::Rect| {
                        (r.x..r.x + r.width).contains(&m.column)
                            && (r.y..r.y + r.height).contains(&m.row)
                    };
                    if hit.close_btn.is_some_and(in_rect) {
                        self.proc_detail = None;
                        return (true, Vec::new());
                    }
                    if hit.open_btn.is_some_and(in_rect) {
                        return (true, vec![Effect::OpenLocation(ui.target.clone())]);
                    }
                    if hit.cmd_btn.is_some_and(in_rect) {
                        let mut effects = Vec::new();
                        if let Some((target, hooked)) = self.request_proc_command() {
                            effects.push(Effect::ReadProcCommand { target, hooked });
                        }
                        return (true, effects);
                    }
                }
            }
            return (false, Vec::new());
        }
        if self.tab == Tab::Gpu
            && let Some(ui) = &self.gpu_detail
        {
            if matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
                if m.row == 0
                    && self
                        .hits
                        .options_btn
                        .is_some_and(|(a, b)| (a..b).contains(&m.column))
                {
                    self.modal = Modal::Options(OptionsUi::default());
                    return (true, Vec::new());
                }
                if let Some(&(_, _, t)) = self
                    .hits
                    .tabs
                    .iter()
                    .find(|(a, b, _)| m.row == 0 && (*a..*b).contains(&m.column))
                {
                    self.set_tab(t);
                    return (true, Vec::new());
                }
                if let Some(hit) = &self.hits.gpu_detail {
                    let in_rect = |r: ratatui::layout::Rect| {
                        (r.x..r.x + r.width).contains(&m.column)
                            && (r.y..r.y + r.height).contains(&m.row)
                    };
                    if hit.close_btn.is_some_and(in_rect) {
                        self.gpu_detail = None;
                        return (true, Vec::new());
                    }
                    if hit.open_btn.is_some_and(in_rect) {
                        return (true, vec![Effect::OpenLocation(ui.target.clone())]);
                    }
                    if hit.runtimes_btn.is_some_and(in_rect) {
                        let target = ui.target.clone();
                        let create = (target.create > 0).then_some(target.create);
                        let mut effects = Vec::new();
                        if let Some(job) =
                            self.request_runtimes_for(target.pid, target.name, create)
                        {
                            effects.push(Effect::RunRuntimes(job));
                        }
                        return (true, effects);
                    }
                }
            }
            return (false, Vec::new());
        }
        (self.raw_mouse(m), Vec::new())
    }

    fn raw_mouse(&mut self, m: MouseEvent) -> bool {
        match m.kind {
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp if self.tab == Tab::Sensors => {
                if m.kind == MouseEventKind::ScrollDown {
                    self.sensors.scroll_down(3);
                } else {
                    self.sensors.scroll_up(3);
                }
                true
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp if self.tab == Tab::Events => {
                if m.kind == MouseEventKind::ScrollDown {
                    self.events_scroll.scroll_down(3);
                } else {
                    self.events_scroll.scroll_up(3);
                }
                true
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                let Some(t) = self.active_table_mut() else {
                    return false;
                };
                t.apply(TableInput::Scroll {
                    down: m.kind == MouseEventKind::ScrollDown,
                    lines: 3,
                });
                true
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if m.row == 0
                    && self
                        .hits
                        .options_btn
                        .is_some_and(|(a, b)| (a..b).contains(&m.column))
                {
                    self.modal = Modal::Options(OptionsUi::default());
                    return true;
                }
                if let Some(&(_, _, t)) = self
                    .hits
                    .tabs
                    .iter()
                    .find(|(a, b, _)| m.row == 0 && (*a..*b).contains(&m.column))
                {
                    self.set_tab(t);
                    return true;
                }
                let Some(h) = &self.hits.list else {
                    return false;
                };
                let header_col = (m.row == h.header_y)
                    .then(|| {
                        h.cols
                            .iter()
                            .find(|(a, b, _)| (*a..*b).contains(&m.column))
                            .map(|&(_, _, c)| c)
                    })
                    .flatten();
                let b = h.body;
                let body_row = (!(m.row == h.header_y)
                    && (b.y..b.y + b.height).contains(&m.row)
                    && (b.x..b.x + b.width).contains(&m.column))
                .then(|| h.offset + usize::from(m.row - b.y))
                .filter(|&i| i < h.len);
                let Some(t) = self.active_table_mut() else {
                    return false;
                };
                if let Some(col) = header_col {
                    t.apply(TableInput::ClickCol(col));
                    return true;
                }
                if let Some(row) = body_row {
                    t.apply(TableInput::SelectRow(row));
                    return true;
                }
                false
            }
            _ => false,
        }
    }
}
