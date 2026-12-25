//! Configuração em `%APPDATA%\wintop\config.toml` (Etapa 7).
//!
//! - Criada com os valores padrão (e comentários) na 1ª execução.
//! - Gravada quando algo muda pela interface (intervalo `+`/`-`, tema `t`, pool `d`), editando
//!   o documento original: comentários e a formatação do usuário ficam. Gravação atômica
//!   (arquivo temporário + troca).
//! - O wintop roda elevado e o arquivo é do usuário: só dados (números, nomes, cores), nada que
//!   vire caminho executado; tamanho limitado; valor inválido = padrão, com aviso.
//! - Arquivo com erro de sintaxe: o wintop abre com os padrões, avisa e **não grava** por cima
//!   (a edição do usuário não se perde).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, SystemTime};

use toml_edit::{Array, DocumentMut, Item, Value, value};

use crate::engine::{DEFAULT_INTERVAL_MS, clamp_interval};

/// Teto do arquivo (um config real tem poucas centenas de bytes).
const MAX_BYTES: u64 = 64 << 10;

/// Apps que o RTSS acompanha mas não são jogos (overlays, navegadores, apps Electron).
pub const DEFAULT_RTSS_IGNORED: &[&str] = &[
    "claude.exe",
    "spotify.exe",
    "spotifast.exe",
    "zapfast.exe",
    "discord.exe",
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "msedgewebview2.exe",
    "steamwebhelper.exe",
    "gameoverlayui64.exe",
    "openlogi-overlay.exe",
    "yourphoneappproxyhost.exe",
    "windowsterminal.exe",
];

/// Recolhimento dos membros do Storage Space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FoldPool {
    /// Recolhe só se não couberem (mais de 12 discos).
    #[default]
    Auto,
    Fold,
    Expand,
}

impl FoldPool {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fold => "fold",
            Self::Expand => "expand",
        }
    }

    pub fn as_option(self) -> Option<bool> {
        match self {
            Self::Auto => None,
            Self::Fold => Some(true),
            Self::Expand => Some(false),
        }
    }
}

/// Time window shown by Overview graphs (`auto` = 1 sample per sub-column, classic behavior).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GraphWindow {
    #[default]
    Auto,
    Min1,
    Min5,
    Min15,
}

impl GraphWindow {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Min1 => "1m",
            Self::Min5 => "5m",
            Self::Min15 => "15m",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Min1 => "1 min",
            Self::Min5 => "5 min",
            Self::Min15 => "15 min",
        }
    }

    /// Window length in seconds (`None` in `Auto` mode).
    pub const fn secs(self) -> Option<u64> {
        match self {
            Self::Auto => None,
            Self::Min1 => Some(60),
            Self::Min5 => Some(300),
            Self::Min15 => Some(900),
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Auto => Self::Min1,
            Self::Min1 => Self::Min5,
            Self::Min5 => Self::Min15,
            Self::Min15 => Self::Auto,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Auto => Self::Min15,
            Self::Min1 => Self::Auto,
            Self::Min5 => Self::Min1,
            Self::Min15 => Self::Min5,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "1m" | "1 min" | "1min" => Some(Self::Min1),
            "5m" | "5 min" | "5min" => Some(Self::Min5),
            "15m" | "15 min" | "15min" => Some(Self::Min15),
            _ => None,
        }
    }
}

/// Preferences: what the interface can change (keys and `F2` Options) and saves to `config.toml`.
/// `Config` and `ui::view::State` hold this same value, so loading and saving are one assignment;
/// `controller::pref_effects` lists the ones the engine or the terminal must hear about.
#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    pub interval_ms: u64,
    pub theme: String,
    /// Recolhimento dos membros do Storage Space.
    pub fold_pool: FoldPool,
    /// Mostrar a caixa de jogo (FPS e frametime) na aba Geral (tecla `f`).
    pub show_game: bool,
    /// Frametime (ms) a partir do qual o gráfico e o valor ficam em destaque.
    pub frametime_alert_ms: f64,
    /// Unidade da rede: bits por segundo (como o Task Manager) ou bytes.
    pub net_bytes: bool,
    /// Mouse na interface (clique nas abas, nas linhas e no cabeçalho; rodinha nas listas).
    pub mouse: bool,
    /// Maximizar a janela do console clássico ao abrir (o atalho abre o conhost com 120x30).
    pub start_maximized: bool,
    /// Símbolos dos gráficos: braille, blocos ou automático pela fonte do console (na abertura).
    pub graph_symbols: crate::ui::glyphs::Symbols,
    /// Color usage percentages (`%`) with the graph gradient across all panels (or keep them plain).
    pub color_usage_pct: bool,
    /// Idioma da interface (en-US padrão; pt-BR).
    pub language: crate::i18n::Lang,
    /// Procurar versão nova no GitHub ao abrir (e oferecer a atualização).
    pub check_updates: bool,
    /// Modo debug: registra todos os erros (inclusive transitórios) em `wintop-debug.log`.
    pub debug: bool,
    /// Show the `User` column on the Processes tab (class 148 SID).
    pub proc_user_col: bool,
    /// Show the real `Disk` column on the Processes tab (class 148 `DiskCounters`).
    pub proc_disk_col: bool,
    /// Show the `Conns` (TCP/UDP sockets) column on the Processes tab.
    pub proc_conns_col: bool,
    /// `Net in`/`Net out` columns (network bytes/s) of the Processes tab.
    pub proc_net_cols: bool,
    /// Show the `Path` (executable path, class 148) column on the Processes tab.
    pub proc_path_col: bool,
    /// Time window for Overview graphs (`auto`, `1m`, `5m`, `15m`).
    pub graph_window: GraphWindow,
    /// CPU temperature alert threshold in °C for the Events tab (`0` = disabled, else `50..=115`).
    pub cpu_temp_alert_c: u32,
    /// GPU temperature alert threshold in °C for the Events tab (`0` = disabled, else `50..=115`).
    pub gpu_temp_alert_c: u32,
    /// FPS drop percentage threshold below rolling average for the Events tab (`0` = disabled, else `10..=90`).
    pub fps_drop_alert_pct: u32,
}

/// The whole `config.toml`: the preferences plus what only the file (or the window) sets.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub prefs: Prefs,
    /// Executáveis (minúsculos) que nunca viram "o jogo".
    pub rtss_ignored: Vec<String>,
    /// Cores trocadas sobre o tema: (nome da cor, "#rrggbb").
    pub colors: Vec<(String, String)>,
    /// Reopen on the monitor and at the position of the last session (portable Windows Terminal).
    pub remember_window: bool,
    /// Last restored-window rectangle (left, top, right, bottom; workspace coordinates), saved by
    /// wintop while it runs.
    pub window_rect: Option<[i32; 4]>,
}

/// Faixa aceita do limite de alerta do frametime (ms).
pub const FRAMETIME_ALERT_RANGE: std::ops::RangeInclusive<f64> = 4.0..=1000.0;
pub const DEFAULT_FRAMETIME_ALERT_MS: f64 = 33.3;
pub const TEMP_ALERT_RANGE: std::ops::RangeInclusive<u32> = 50..=115;
pub const DEFAULT_CPU_TEMP_ALERT_C: u32 = 90;
pub const DEFAULT_GPU_TEMP_ALERT_C: u32 = 85;
pub const FPS_DROP_ALERT_RANGE: std::ops::RangeInclusive<u32> = 10..=90;
pub const DEFAULT_FPS_DROP_ALERT_PCT: u32 = 30;

impl Default for Prefs {
    fn default() -> Self {
        Self {
            interval_ms: DEFAULT_INTERVAL_MS,
            theme: "default".into(),
            fold_pool: FoldPool::Auto,
            show_game: true,
            frametime_alert_ms: DEFAULT_FRAMETIME_ALERT_MS,
            net_bytes: false,
            mouse: true,
            start_maximized: true,
            graph_symbols: crate::ui::glyphs::Symbols::Auto,
            color_usage_pct: true,
            language: crate::i18n::Lang::EnUs,
            check_updates: true,
            debug: false,
            proc_user_col: true,
            proc_disk_col: true,
            proc_conns_col: false,
            proc_net_cols: true,
            proc_path_col: true,
            graph_window: GraphWindow::Auto,
            cpu_temp_alert_c: DEFAULT_CPU_TEMP_ALERT_C,
            gpu_temp_alert_c: DEFAULT_GPU_TEMP_ALERT_C,
            fps_drop_alert_pct: DEFAULT_FPS_DROP_ALERT_PCT,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            prefs: Prefs::default(),
            rtss_ignored: DEFAULT_RTSS_IGNORED
                .iter()
                .map(ToString::to_string)
                .collect(),
            colors: Vec::new(),
            remember_window: true,
            window_rect: None,
        }
    }
}

/// Texto do arquivo criado na 1ª execução.
/// O modelo do `config.toml` com os padrões (testes conferem o que ele documenta).
#[cfg(test)]
pub(crate) fn template_text() -> String {
    template(&Config::default())
}

fn template(c: &Config) -> String {
    let ignored: Vec<String> = c
        .rtss_ignored
        .iter()
        .map(|n| format!("    \"{n}\",\n"))
        .collect();
    format!(
        "# wintop configuration. Edits here apply within a few seconds, even with wintop open;\n\
         # changes made in the UI (F2 options menu or +/-) are saved here, keeping comments.\n\
         \n\
         # Refresh interval in milliseconds (100 to 10000, steps of 100). Keys: + and -.\n\
         interval_ms = {}\n\
         \n\
         # Color theme: default, nord, gruvbox, dracula, light, mono, auto. Also in F2 Options.\n\
         theme = \"{}\"\n\
         \n\
         # Storage Space members in the disk box: auto, fold, expand. Also in F2 Options.\n\
         fold_pool = \"{}\"\n\
         \n\
         # Show the game box (FPS and frametime) on Overview. Key: f.\n\
         show_game = {}\n\
         \n\
         # Frametime (ms) from which the game box highlights it (33.3 = below 30 FPS).\n\
         frametime_alert_ms = {}\n\
         \n\
         # Network rates in \"bits\" per second (like Task Manager) or \"bytes\".\n\
         net_unit = \"{}\"\n\
         \n\
         # Mouse: click tabs, rows and column headers, wheel scrolls the lists. With it on,\n\
         # select text in the terminal with Shift+drag.\n\
         mouse = {}\n\
         \n\
         # Maximize the wintop terminal window on start (portable Windows Terminal or classic\n\
         # console fallback). An unrelated installed Windows Terminal window is not touched.\n\
         start_maximized = {}\n\
         \n\
         # Reopen on the monitor and at the position wintop had when it closed (with\n\
         # start_maximized, maximized on that monitor). wintop keeps window_rect up to date.\n\
         remember_window = {}\n\
         \n\
         # Graph and bar symbols: \"auto\" (sixel when supported, else braille), \"sixel\",\n\
         # \"braille\" (like btop), or \"block\" (eighth-blocks).\n\
         graph_symbols = \"{}\"\n\
         \n\
         # Color usage percentages (%) with the graph gradient across all panels.\n\
         color_usage_pct = {}\n\
         \n\
         # Interface language: \"en-US\" (default) or \"pt-BR\" (Brazilian Portuguese).\n\
         language = \"{}\"\n\
         \n\
         # Look for a new version on GitHub when wintop opens and offer to install it (the\n\
         # download is checked against the wintop signing key before anything is replaced).\n\
         check_updates = {}\n\
         \n\
         # Debug mode: log all errors (including transient/tolerated ones) to wintop-debug.log\n\
         # next to this file, rotating at 2 MB.\n\
         debug = {}\n\
         \n\
         # Optional Processes tab columns (also in F2 Options -> Processes).\n\
         proc_user_col = {}\n\
         proc_disk_col = {}\n\
         proc_conns_col = {}\n\
         proc_net_cols = {}\n\
         proc_path_col = {}\n\
         \n\
         # Overview graph time window: \"auto\" (panel width), \"1m\", \"5m\", or \"15m\". Key: w.\n\
         graph_window = \"{}\"\n\
         \n\
         # Events tab alert thresholds (0 disables each alert; also in F2 Options -> Alerts).\n\
         cpu_temp_alert_c = {}\n\
         gpu_temp_alert_c = {}\n\
         fps_drop_alert_pct = {}\n\
         \n\
         [rtss]\n\
         # Apps hooked by RTSS that are never treated as the game (lowercase executable names).\n\
         ignored = [\n{}]\n\
         \n\
         [colors]\n\
         # Override single theme colors with \"#rrggbb\", e.g. border = \"#4b5263\".\n\
         # UI: border, title, text, label, accent, ok, warn, neutral, fail, selected, dim.\n\
         # Graphs & bars: net_send, net_recv, fps, frametime, frametime_spike, fps_over,\n\
         #   fps_low, encode, decode, ram_in_use, ram_compressed, ram_modified, ram_standby, game,\n\
         #   disk_low (free disk space under 10%),\n\
         #   vram_app, vram_compositor, vram_browser, vram_system, vram_kernel, low, mid, high.\n",
        c.prefs.interval_ms,
        c.prefs.theme,
        c.prefs.fold_pool.name(),
        c.prefs.show_game,
        c.prefs.frametime_alert_ms,
        if c.prefs.net_bytes { "bytes" } else { "bits" },
        c.prefs.mouse,
        c.prefs.start_maximized,
        c.remember_window,
        c.prefs.graph_symbols.name(),
        c.prefs.color_usage_pct,
        c.prefs.language.code(),
        c.prefs.check_updates,
        c.prefs.debug,
        c.prefs.proc_user_col,
        c.prefs.proc_disk_col,
        c.prefs.proc_conns_col,
        c.prefs.proc_net_cols,
        c.prefs.proc_path_col,
        c.prefs.graph_window.name(),
        c.prefs.cpu_temp_alert_c,
        c.prefs.gpu_temp_alert_c,
        c.prefs.fps_drop_alert_pct,
        ignored.concat()
    )
}

/// Pasta e arquivo dentro de `AppData\Roaming`.
const DIR: &str = "wintop";
const FILE: &str = "config.toml";

/// Where `config.toml` lives, with its full path computed once (the reload check reads its date
/// every 2 s without building a path).
#[derive(Clone, Debug, PartialEq, Eq)]
struct ConfigDir {
    place: Place,
    file: PathBuf,
}

/// A subfolder of `AppData\Roaming` or the exe's own folder (portable).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Place {
    /// `<base>\<dir>` (e.g. `AppData\Roaming\wintop`, or a test folder inside `Roaming`).
    Roaming { base: PathBuf, dir: String },
    /// The exe's own folder in portable mode (a drive root too, e.g. `D:\`).
    Portable(PathBuf),
}

impl ConfigDir {
    fn roaming(base: PathBuf, dir: String) -> Self {
        let file = base.join(&dir).join(FILE);
        Self {
            place: Place::Roaming { base, dir },
            file,
        }
    }

    fn portable(dir: PathBuf) -> Self {
        let file = dir.join(FILE);
        Self {
            place: Place::Portable(dir),
            file,
        }
    }

    fn file_path(&self) -> &Path {
        &self.file
    }

    fn open(&self, create: bool) -> Result<Option<crate::userfile::UserDir>, String> {
        match &self.place {
            Place::Portable(d) => crate::userfile::UserDir::open_exe_dir(d).map(Some),
            Place::Roaming { base, dir } => crate::userfile::UserDir::open(base, dir, create),
        }
    }

    fn mtime(&self) -> Option<SystemTime> {
        let meta = std::fs::symlink_metadata(self.file_path()).ok()?;
        meta.file_type().is_file().then(|| meta.modified().ok())?
    }

    fn load(&self, create: bool) -> Loaded {
        load_at(Some(self.clone()), create)
    }
}

/// Loaded configuration: the values and the warnings (invalid values, broken file). The TOML
/// document is not kept: a save reads the file again to keep comments and formatting.
pub struct Loaded {
    pub config: Config,
    /// Localização do config (`AppData\Roaming\wintop` ou pasta portátil).
    loc: Option<ConfigDir>,
    /// Problemas encontrados ao ler (a interface mostra o primeiro).
    pub warnings: Vec<String>,
    /// Gravação liberada (não com o arquivo do usuário em erro de sintaxe ou ilegível).
    writable: bool,
}

#[cfg(test)]
impl Loaded {
    /// Config só em memória (sem arquivo nem gravação), para testes da interface.
    pub(crate) fn in_memory(config: Config) -> Self {
        Self {
            config,
            loc: None,
            warnings: Vec::new(),
            writable: false,
        }
    }
}

/// `AppData\Roaming` do usuário (Known Folder, não a variável de ambiente).
pub fn roaming() -> Option<PathBuf> {
    crate::win::known_folder(&windows::Win32::UI::Shell::FOLDERID_RoamingAppData).ok()
}

/// Pasta do exe no modo portátil (o config fica nela); definida uma vez, na partida.
static PORTABLE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Modo portátil: o `config.toml` passa a ser `<dir>\config.toml` (`dir` = pasta do exe).
pub fn set_portable(dir: PathBuf) {
    let _ = PORTABLE.set(dir);
}

/// Local do config: pasta do exe no modo portátil, senão `%APPDATA%\wintop`.
fn home() -> Option<ConfigDir> {
    if let Some(d) = PORTABLE.get() {
        return Some(ConfigDir::portable(d.clone()));
    }
    Some(ConfigDir::roaming(roaming()?, DIR.to_string()))
}

/// Abre a pasta do config (`%APPDATA%\wintop` ou a pasta do exe no modo portátil) pelo
/// `userfile`. Usada também pelo log de debug.
pub fn open_home_dir(create: bool) -> Result<Option<crate::userfile::UserDir>, String> {
    let Some(loc) = home() else {
        return Err("no AppData folder".into());
    };
    loc.open(create)
}

/// Caminho do arquivo, para exibir: `%APPDATA%\wintop\config.toml` (ou o portátil).
pub fn default_path() -> Option<PathBuf> {
    home().map(|loc| loc.file)
}

/// Opens the configuration folder in Explorer (with `config.toml` selected when it exists).
/// Runs off the UI thread: validates the folder through `userfile` and starts `explorer.exe`
/// by its absolute path in the Windows directory.
pub fn open_config_folder() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let _ = open_home_dir(false)?;
    let path = default_path().ok_or("no AppData folder")?;
    if !crate::win::is_local_absolute(&path) {
        return Err("config folder: unexpected path".into());
    }
    let path_str = path.to_string_lossy();
    if path_str.contains('"') {
        return Err("config folder: unexpected path".into());
    }
    let explorer = crate::win::windows_dir()
        .ok_or("Windows folder not found")?
        .join("explorer.exe");
    let raw = if path.is_file() {
        format!("/select,\"{path_str}\"")
    } else if let Some(dir) = path.parent().filter(|d| d.is_dir()) {
        format!("\"{}\"", dir.to_string_lossy())
    } else {
        return Err("config folder not found".into());
    };
    std::process::Command::new(explorer)
        .raw_arg(raw)
        .spawn()
        .map_err(|e| format!("Explorer: {e}"))?;
    Ok(())
}

/// Lê o config do lugar em uso (portátil ou `%APPDATA%`); `create` como em `load`.
pub fn load_home(create: bool) -> Loaded {
    load_at(home(), create)
}

/// Lê o arquivo em `<base>\wintop\config.toml`; `create`: cria com os padrões se faltar (a
/// interface; o `--check` só lê). Todo acesso passa por `userfile` (o wintop roda elevado e a
/// pasta é do usuário: links e redirecionamentos são recusados).
#[cfg(test)]
fn load_in(base: Option<PathBuf>, dir_name: &str, create: bool) -> Loaded {
    load_at(
        base.map(|b| ConfigDir::roaming(b, dir_name.to_string())),
        create,
    )
}

fn load_at(loc: Option<ConfigDir>, create: bool) -> Loaded {
    let mut l = Loaded {
        config: Config::default(),
        loc: loc.clone(),
        warnings: Vec::new(),
        writable: loc.is_some(),
    };
    let Some(loc) = loc else {
        l.warnings
            .push("config: no AppData folder (defaults, not saved)".into());
        return l;
    };
    let dir = match loc.open(create) {
        Ok(Some(d)) => d,
        // Sem a pasta no modo só leitura (a base passou nas checagens): padrões, sem aviso.
        Ok(None) => return l,
        Err(e) => {
            l.warnings
                .push(format!("config: {e} (defaults, not saved)"));
            l.writable = false;
            return l;
        }
    };
    let text = match dir.read(FILE, MAX_BYTES) {
        Ok(Some(t)) => t,
        Ok(None) => {
            // 1ª execução: cria com os padrões (comentados).
            let text = template(&l.config);
            if create && let Err(e) = dir.write(FILE, &text) {
                l.warnings.push(format!("config: could not create it: {e}"));
                l.writable = false;
            }
            return l;
        }
        Err(e) => {
            l.warnings
                .push(format!("config: {e} (defaults, not saved)"));
            l.writable = false;
            return l;
        }
    };
    match text.parse::<DocumentMut>() {
        Ok(doc) => l.config = from_doc(&doc, &mut l.warnings),
        Err(e) => {
            l.warnings.push(format!(
                "config: syntax error ({}); defaults, not saved",
                syntax_error(&e)
            ));
            l.writable = false;
        }
    }
    l
}

/// First line of a TOML parse error, safe to show.
fn syntax_error(e: &toml_edit::TomlError) -> String {
    crate::win::printable(e.to_string().lines().next().unwrap_or_default())
}

/// Valores do documento; o que for inválido fica no padrão, com aviso.
fn from_doc(doc: &DocumentMut, warn: &mut Vec<String>) -> Config {
    let mut c = Config::default();
    if let Some(v) = doc.get("interval_ms") {
        match v.as_integer() {
            Some(n) if n > 0 => c.prefs.interval_ms = clamp_interval(n as u64),
            _ => warn.push("config: interval_ms must be a positive number".into()),
        }
    }
    if let Some(v) = doc.get("theme") {
        match v.as_str() {
            Some(t) if crate::ui::theme::exists(t) => c.prefs.theme = t.to_string(),
            Some(t) => warn.push(format!(
                "config: unknown theme \"{}\"",
                crate::win::printable(t)
            )),
            None => warn.push("config: theme must be text".into()),
        }
    }
    if let Some(v) = doc.get("fold_pool") {
        c.prefs.fold_pool = match v.as_str() {
            Some("auto") => FoldPool::Auto,
            Some("fold") => FoldPool::Fold,
            Some("expand") => FoldPool::Expand,
            _ => {
                warn.push("config: fold_pool must be auto, fold or expand".into());
                FoldPool::Auto
            }
        };
    }
    if let Some(v) = doc.get("show_game") {
        match v.as_bool() {
            Some(b) => c.prefs.show_game = b,
            None => warn.push("config: show_game must be true or false".into()),
        }
    }
    if let Some(v) = doc.get("frametime_alert_ms") {
        let n = v.as_float().or_else(|| v.as_integer().map(|i| i as f64));
        match n {
            Some(ms) if FRAMETIME_ALERT_RANGE.contains(&ms) => c.prefs.frametime_alert_ms = ms,
            _ => warn.push("config: frametime_alert_ms must be a number from 4 to 1000".into()),
        }
    }
    if let Some(v) = doc.get("net_unit") {
        match v.as_str() {
            Some("bits") => c.prefs.net_bytes = false,
            Some("bytes") => c.prefs.net_bytes = true,
            _ => warn.push("config: net_unit must be bits or bytes".into()),
        }
    }
    if let Some(v) = doc.get("graph_symbols") {
        match v.as_str().and_then(crate::ui::glyphs::Symbols::from_name) {
            Some(s) => c.prefs.graph_symbols = s,
            None => warn.push("config: graph_symbols must be auto, sixel, braille or block".into()),
        }
    }
    if let Some(v) = doc.get("color_usage_pct") {
        match v.as_bool() {
            Some(b) => c.prefs.color_usage_pct = b,
            None => warn.push("config: color_usage_pct must be true or false".into()),
        }
    }
    if let Some(v) = doc.get("language") {
        match v.as_str().and_then(crate::i18n::Lang::from_code) {
            Some(l) => c.prefs.language = l,
            None => warn.push("config: language must be en-US or pt-BR".into()),
        }
    }
    if let Some(v) = doc.get("start_maximized") {
        match v.as_bool() {
            Some(b) => c.prefs.start_maximized = b,
            None => warn.push("config: start_maximized must be true or false".into()),
        }
    }
    if let Some(v) = doc.get("remember_window") {
        match v.as_bool() {
            Some(b) => c.remember_window = b,
            None => warn.push("config: remember_window must be true or false".into()),
        }
    }
    if let Some(v) = doc.get("window_rect") {
        match parse_window_rect(v) {
            Some(r) => c.window_rect = Some(r),
            None => warn.push("config: window_rect must be [left, top, right, bottom]".into()),
        }
    }
    if let Some(v) = doc.get("check_updates") {
        match v.as_bool() {
            Some(b) => c.prefs.check_updates = b,
            None => warn.push("config: check_updates must be true or false".into()),
        }
    }
    if let Some(v) = doc.get("debug") {
        match v.as_bool() {
            Some(b) => c.prefs.debug = b,
            None => warn.push("config: debug must be true or false".into()),
        }
    }
    if let Some(v) = doc.get("proc_user_col") {
        match v.as_bool() {
            Some(b) => c.prefs.proc_user_col = b,
            None => warn.push("config: proc_user_col must be true or false".into()),
        }
    }
    if let Some(v) = doc.get("proc_disk_col") {
        match v.as_bool() {
            Some(b) => c.prefs.proc_disk_col = b,
            None => warn.push("config: proc_disk_col must be true or false".into()),
        }
    }
    if let Some(v) = doc.get("proc_conns_col") {
        match v.as_bool() {
            Some(b) => c.prefs.proc_conns_col = b,
            None => warn.push("config: proc_conns_col must be true or false".into()),
        }
    }
    if let Some(v) = doc.get("proc_net_cols") {
        match v.as_bool() {
            Some(b) => c.prefs.proc_net_cols = b,
            None => warn.push("config: proc_net_cols must be true or false".into()),
        }
    }
    if let Some(v) = doc.get("proc_path_col") {
        match v.as_bool() {
            Some(b) => c.prefs.proc_path_col = b,
            None => warn.push("config: proc_path_col must be true or false".into()),
        }
    }
    if let Some(v) = doc.get("graph_window") {
        match v.as_str().and_then(GraphWindow::parse) {
            Some(w) => c.prefs.graph_window = w,
            None => warn.push("config: graph_window must be auto, 1m, 5m or 15m".into()),
        }
    }
    if let Some(v) = doc.get("cpu_temp_alert_c") {
        match v.as_integer().and_then(|n| u32::try_from(n).ok()) {
            Some(0) => c.prefs.cpu_temp_alert_c = 0,
            Some(t) if TEMP_ALERT_RANGE.contains(&t) => c.prefs.cpu_temp_alert_c = t,
            _ => warn.push("config: cpu_temp_alert_c must be 0 or 50..=115".into()),
        }
    }
    if let Some(v) = doc.get("gpu_temp_alert_c") {
        match v.as_integer().and_then(|n| u32::try_from(n).ok()) {
            Some(0) => c.prefs.gpu_temp_alert_c = 0,
            Some(t) if TEMP_ALERT_RANGE.contains(&t) => c.prefs.gpu_temp_alert_c = t,
            _ => warn.push("config: gpu_temp_alert_c must be 0 or 50..=115".into()),
        }
    }
    if let Some(v) = doc.get("fps_drop_alert_pct") {
        match v.as_integer().and_then(|n| u32::try_from(n).ok()) {
            Some(0) => c.prefs.fps_drop_alert_pct = 0,
            Some(p) if FPS_DROP_ALERT_RANGE.contains(&p) => c.prefs.fps_drop_alert_pct = p,
            _ => warn.push("config: fps_drop_alert_pct must be 0 or 10..=90".into()),
        }
    }
    if let Some(v) = doc.get("mouse") {
        match v.as_bool() {
            Some(b) => c.prefs.mouse = b,
            None => warn.push("config: mouse must be true or false".into()),
        }
    }
    if doc.get("rtss").is_some_and(|t| t.as_table_like().is_none()) {
        warn.push("config: rtss must be a table ([rtss])".into());
    }
    if let Some(list) = doc.get("rtss").and_then(|t| t.get("ignored")) {
        match list.as_array() {
            Some(a) => {
                c.rtss_ignored = a
                    .iter()
                    .filter_map(Value::as_str)
                    .take(256)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty() && s.len() <= 260)
                    .collect();
            }
            None => warn.push("config: rtss.ignored must be a list of names".into()),
        }
    }
    if doc
        .get("colors")
        .is_some_and(|t| t.as_table_like().is_none())
    {
        warn.push("config: colors must be a table ([colors])".into());
    }
    if let Some(t) = doc.get("colors").and_then(Item::as_table_like) {
        for (k, v) in t.iter().take(64) {
            match v.as_str() {
                Some(hex) if crate::ui::theme::parse_hex(hex).is_some() => {
                    if crate::ui::theme::is_color_name(k) {
                        c.colors.push((k.to_string(), hex.to_string()));
                    } else {
                        warn.push(format!(
                            "config: unknown color \"{}\"",
                            crate::win::printable(k)
                        ));
                    }
                }
                _ => warn.push(format!(
                    "config: colors.{} must be \"#rrggbb\"",
                    crate::win::printable(k)
                )),
            }
        }
    }
    c
}

/// Values editable from the UI (Options menu and +/-), written in place while keeping user
/// comments, `[rtss]` and `[colors]` intact.
/// `[left, top, right, bottom]` with a positive width and height.
fn parse_window_rect(v: &Item) -> Option<[i32; 4]> {
    let a = v.as_array()?;
    if a.len() != 4 {
        return None;
    }
    let mut r = [0i32; 4];
    for (slot, x) in r.iter_mut().zip(a.iter()) {
        *slot = i32::try_from(x.as_integer()?).ok()?;
    }
    (r[2] > r[0] && r[3] > r[1]).then_some(r)
}

fn update_doc(doc: &mut DocumentMut, c: &Config) {
    doc["interval_ms"] = value(c.prefs.interval_ms as i64);
    doc["theme"] = value(c.prefs.theme.as_str());
    doc["fold_pool"] = value(c.prefs.fold_pool.name());
    doc["show_game"] = value(c.prefs.show_game);
    doc["frametime_alert_ms"] = value(c.prefs.frametime_alert_ms);
    doc["net_unit"] = value(if c.prefs.net_bytes { "bytes" } else { "bits" });
    doc["mouse"] = value(c.prefs.mouse);
    doc["start_maximized"] = value(c.prefs.start_maximized);
    doc["graph_symbols"] = value(c.prefs.graph_symbols.name());
    doc["color_usage_pct"] = value(c.prefs.color_usage_pct);
    doc["language"] = value(c.prefs.language.code());
    doc["check_updates"] = value(c.prefs.check_updates);
    doc["debug"] = value(c.prefs.debug);
    doc["proc_user_col"] = value(c.prefs.proc_user_col);
    doc["proc_disk_col"] = value(c.prefs.proc_disk_col);
    doc["proc_conns_col"] = value(c.prefs.proc_conns_col);
    doc["proc_net_cols"] = value(c.prefs.proc_net_cols);
    doc["proc_path_col"] = value(c.prefs.proc_path_col);
    doc["graph_window"] = value(c.prefs.graph_window.name());
    doc["cpu_temp_alert_c"] = value(i64::from(c.prefs.cpu_temp_alert_c));
    doc["gpu_temp_alert_c"] = value(i64::from(c.prefs.gpu_temp_alert_c));
    doc["fps_drop_alert_pct"] = value(i64::from(c.prefs.fps_drop_alert_pct));
    doc["remember_window"] = value(c.remember_window);
    if let Some(r) = c.window_rect {
        doc["window_rect"] = value(r.iter().map(|&n| i64::from(n)).collect::<Array>());
    }
    // A lista do RTSS só entra se a tabela não existe (um `rtss` que não é tabela fica como
    // o usuário deixou: indexar nele derrubaria o programa).
    if doc.get("rtss").is_none() {
        let mut a = Array::new();
        for n in &c.rtss_ignored {
            a.push(n.as_str());
        }
        let mut t = toml_edit::Table::new();
        t.insert("ignored", value(a));
        doc.insert("rtss", Item::Table(t));
    }
}

/// A pending `config.toml` save, written off the UI thread.
struct SaveJob {
    loc: ConfigDir,
    config: Config,
}

impl SaveJob {
    /// Reads the file again, applies the values the UI changes (comments and the user's
    /// formatting stay), writes it atomically and drops the document. A missing file is
    /// created from the template; a file with a syntax error is never overwritten.
    fn write(&self) -> Result<(), String> {
        let dir = self.loc.open(true)?.ok_or("config folder not created")?;
        let mut doc = match dir.read(FILE, MAX_BYTES)? {
            Some(text) => text.parse::<DocumentMut>().map_err(|e| {
                format!(
                    "config not saved, syntax error in the file: {}",
                    syntax_error(&e)
                )
            })?,
            None => template(&self.config).parse().unwrap_or_default(),
        };
        update_doc(&mut doc, &self.config);
        let text = doc.to_string();
        drop(doc);
        dir.write(FILE, &text)
    }
}

impl Loaded {
    /// Takes the new values and returns the save for the disk.
    fn prepare_save(&mut self, c: &Config) -> Result<SaveJob, String> {
        if !self.writable {
            return Err("config not saved (see the warning)".into());
        }
        let loc = self.loc.clone().ok_or("no AppData folder")?;
        self.config = c.clone();
        Ok(SaveJob {
            loc,
            config: c.clone(),
        })
    }

    /// Grava os valores que a interface muda (intervalo, tema, pool), mantendo o resto do
    /// documento. Devolve o erro para a interface avisar.
    #[cfg(test)]
    fn save(&mut self, c: &Config) -> Result<(), String> {
        let prev = self.config.clone();
        let job = self.prepare_save(c)?;
        if let Err(e) = job.write() {
            self.config = prev;
            return Err(e);
        }
        Ok(())
    }
}

/// Eventos assíncronos do `Store` para a interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreEvent {
    /// O arquivo mudou no disco e foi recarregado (`config()` e `warnings()` atualizados).
    Reloaded,
    /// A gravação em segundo plano terminou sem erro.
    Saved,
    /// A gravação falhou (`config()` voltou para o último estado persistido).
    SaveFailed(String),
}

struct PendingSave {
    latest: Option<(u64, SaveJob)>,
    closed: bool,
    /// The `cfg-save` worker is running (it clears this itself, under the lock, when it exits
    /// idle, so a save never lands in a queue nobody reads).
    running: bool,
}

/// How long the `cfg-save` worker waits for another save before exiting (saves come in bursts:
/// `+`/`-`, the Options menu, the window placement).
const WORKER_IDLE: Duration = Duration::from_secs(5);

/// Stack of the `cfg-save` worker: it only parses, edits and writes a file of at most
/// `MAX_BYTES`. The worst case is an array nested up to `toml_edit`'s limit (80): measured at
/// 64-96 KiB in release and 128-512 KiB in debug builds (unoptimized frames).
const WORKER_STACK: usize = if cfg!(debug_assertions) {
    1 << 20
} else {
    256 << 10
};

type SaveResult = (u64, Config, Result<(), String>, Option<SystemTime>);

/// Estado vivo do `config.toml`: guarda a configuração atual, o último estado gravado em disco
/// (para rollback em falha), a data vista para recarga externa e o worker que coalesça gravações.
pub struct Store {
    loaded: Loaded,
    persisted: Config,
    mtime: Option<SystemTime>,
    seq: u64,
    pending: Arc<(Mutex<PendingSave>, Condvar)>,
    results: mpsc::Receiver<SaveResult>,
    results_tx: mpsc::Sender<SaveResult>,
    join: Option<std::thread::JoinHandle<()>>,
    /// Idle time before the worker exits (`WORKER_IDLE`; shorter in tests).
    idle: Duration,
}

impl Store {
    /// Abre o `config.toml` do lugar em uso (portátil ou `%APPDATA%`); `create` cria na 1ª vez.
    pub fn load_home(create: bool) -> Self {
        Self::from_loaded(load_home(create))
    }

    fn from_loaded(loaded: Loaded) -> Self {
        let mtime = loaded.loc.as_ref().and_then(ConfigDir::mtime);
        let persisted = loaded.config.clone();
        let (results_tx, results) = mpsc::channel();
        let pending = Arc::new((
            Mutex::new(PendingSave {
                latest: None,
                closed: false,
                running: false,
            }),
            Condvar::new(),
        ));
        Self {
            loaded,
            persisted,
            mtime,
            seq: 0,
            pending,
            results,
            results_tx,
            join: None,
            idle: WORKER_IDLE,
        }
    }

    /// Config só em memória (sem arquivo nem worker), para testes.
    #[cfg(test)]
    pub(crate) fn in_memory(config: Config) -> Self {
        Self::from_loaded(Loaded::in_memory(config))
    }

    pub fn config(&self) -> &Config {
        &self.loaded.config
    }

    pub fn warnings(&self) -> &[String] {
        &self.loaded.warnings
    }

    #[cfg(test)]
    pub(crate) fn writable(&self) -> bool {
        self.loaded.writable
    }

    /// Starts the `cfg-save` worker (the caller already set `running` under the lock). It
    /// exits after `idle` without a save; the next save starts a new one.
    fn spawn_worker(&mut self) -> bool {
        // A worker that exited idle: its handle is joined (it already returned) and replaced.
        if let Some(old) = self.join.take() {
            let _ = old.join();
        }
        let shared = Arc::clone(&self.pending);
        let tx = self.results_tx.clone();
        let idle = self.idle;
        let spawned = std::thread::Builder::new()
            .name("cfg-save".into())
            .stack_size(WORKER_STACK)
            .spawn(move || {
                let (lock, cvar) = &*shared;
                loop {
                    let (seq, job) = {
                        let mut guard = lock
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        loop {
                            if let Some(item) = guard.latest.take() {
                                break item;
                            }
                            if guard.closed {
                                guard.running = false;
                                return;
                            }
                            let (g, wait) = cvar
                                .wait_timeout(guard, idle)
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            guard = g;
                            if wait.timed_out() && guard.latest.is_none() && !guard.closed {
                                guard.running = false;
                                return;
                            }
                        }
                    };
                    let r = job.write();
                    let mtime = r.is_ok().then(|| job.loc.mtime()).flatten();
                    let _ = tx.send((seq, job.config, r, mtime));
                }
            });
        match spawned {
            Ok(h) => {
                self.join = Some(h);
                true
            }
            Err(_) => false,
        }
    }

    /// Atualiza em memória e enfileira a gravação em segundo plano (coalescendo rajadas).
    /// Ignora quando o valor não mudou ou quando o arquivo está bloqueado contra sobrescrita.
    pub fn save(&mut self, c: &Config) -> Option<StoreEvent> {
        if !self.loaded.writable || *c == self.loaded.config {
            return None;
        }
        let job = match self.loaded.prepare_save(c) {
            Ok(j) => j,
            Err(e) => return Some(StoreEvent::SaveFailed(e)),
        };
        self.seq += 1;
        let seq = self.seq;
        let (lock, cvar) = &*self.pending;
        let start = {
            let mut guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.latest = Some((seq, job));
            cvar.notify_one();
            !std::mem::replace(&mut guard.running, true)
        };
        if !start || self.spawn_worker() {
            return None;
        }
        // No thread: write here.
        let (lock, _) = &*self.pending;
        let item = {
            let mut guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.running = false;
            guard.latest.take()
        };
        let (seq, job) = item?;
        let r = job.write();
        let mtime = r.is_ok().then(|| job.loc.mtime()).flatten();
        self.finish_save(seq, job.config, r, mtime)
    }

    fn finish_save(
        &mut self,
        seq: u64,
        written: Config,
        r: Result<(), String>,
        mtime: Option<SystemTime>,
    ) -> Option<StoreEvent> {
        match r {
            Ok(()) => {
                self.persisted = written;
                if mtime.is_some() {
                    self.mtime = mtime;
                }
                (seq == self.seq).then_some(StoreEvent::Saved)
            }
            Err(e) => {
                if seq == self.seq {
                    self.loaded.config = self.persisted.clone();
                }
                Some(StoreEvent::SaveFailed(e))
            }
        }
    }

    /// Recolhe conclusões das gravações em segundo plano.
    pub fn poll(&mut self) -> Vec<StoreEvent> {
        let mut events = Vec::new();
        while let Ok((seq, written, r, mtime)) = self.results.try_recv() {
            if let Some(ev) = self.finish_save(seq, written, r, mtime) {
                events.push(ev);
            }
        }
        events
    }

    /// Confere a data de modificação do arquivo e recarrega se mudou fora do wintop.
    pub fn check_reload(&mut self) -> Option<StoreEvent> {
        let loc = self.loaded.loc.as_ref()?;
        let m = loc.mtime();
        if m == self.mtime {
            return None;
        }
        self.mtime = m;
        let new = loc.load(false);
        let changed = new.config != self.loaded.config || new.warnings != self.loaded.warnings;
        self.loaded = new;
        self.persisted = self.loaded.config.clone();
        changed.then_some(StoreEvent::Reloaded)
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.pending;
        {
            let mut guard = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.closed = true;
            cvar.notify_all();
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `window_rect` takes four integers with a positive size; anything else is refused.
    #[test]
    fn window_rect_parses_only_a_real_rectangle() {
        let get = |t: &str| {
            let doc: DocumentMut = t.parse().expect("toml");
            parse_window_rect(&doc["r"])
        };
        assert_eq!(get("r = [-1920, 0, 0, 1040]"), Some([-1920, 0, 0, 1040]));
        assert_eq!(get("r = [10, 10, 10, 500]"), None);
        assert_eq!(get("r = [0, 0, 800]"), None);
        assert_eq!(get("r = [0, 0, 800, 99999999999]"), None);
        assert_eq!(get("r = \"0,0,800,600\""), None);
    }

    /// Pasta de teste dentro da Roaming real, removida automaticamente no `Drop`.
    struct TestDir {
        base: PathBuf,
        dir: String,
        file: PathBuf,
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.base.join(&self.dir));
        }
    }

    /// Pasta de teste dentro da Roaming real (do usuário, como a de verdade), sem encostar no
    /// `wintop\config.toml`.
    fn temp(name: &str) -> TestDir {
        let base = roaming().expect("Roaming");
        let dir = format!("wintop_test_{}_{name}", std::process::id());
        let _ = std::fs::remove_dir_all(base.join(&dir));
        let file = base.join(&dir).join(FILE);
        TestDir { base, dir, file }
    }

    /// Arquivo qualquer: a leitura dá valores válidos (ou os padrões), e a regravação do que a
    /// interface muda continua um TOML válido com esses valores.
    #[test]
    fn fuzz_arquivo_de_configuracao() {
        let full = "interval_ms = 500\ntheme = \"nord\"\nfold_pool = \"fold\"\n\
                    color_usage_pct = false\nremember_window = false\n\
                    window_rect = [0, 0, 800, 600]\n\
                    [rtss]\nignored = [\"a.exe\", \"B.EXE \"]\n[colors]\nborder = \"#112233\"\n";
        let odd =
            "rtss = 3\ncolors = { text = \"#zzzzzz\", nope = \"#000000\" }\ninterval_ms = -1\n";
        let tpl = template(&Config::default());
        crate::fuzz::run_text("config", &[full, odd, &tpl], 4096, |text| {
            let Ok(mut doc) = text.parse::<DocumentMut>() else {
                return;
            };
            let mut warn = Vec::new();
            let c = from_doc(&doc, &mut warn);
            use crate::engine::{MAX_INTERVAL_MS, MIN_INTERVAL_MS, STEP_MS};
            assert!((MIN_INTERVAL_MS..=MAX_INTERVAL_MS).contains(&c.prefs.interval_ms));
            assert_eq!(c.prefs.interval_ms % STEP_MS, 0);
            assert!(crate::ui::theme::exists(&c.prefs.theme));
            assert!(c.rtss_ignored.len() <= 256);
            assert!(c.rtss_ignored.iter().all(|n| {
                !n.is_empty() && n.len() <= 260 && *n == n.trim().to_ascii_lowercase()
            }));
            assert!(c.colors.len() <= 64);
            assert!(c.colors.iter().all(|(k, v)| {
                crate::ui::theme::is_color_name(k) && crate::ui::theme::parse_hex(v).is_some()
            }));
            assert!(warn.iter().all(|w| !w.chars().any(char::is_control)));
            update_doc(&mut doc, &c);
            let again: DocumentMut = doc.to_string().parse().expect("regravado inválido");
            // The whole struct, so a new option cannot be left out of the check.
            assert_eq!(from_doc(&again, &mut Vec::new()), c);
        });
    }

    #[test]
    fn primeira_execucao_cria_com_os_padroes() {
        let t = temp("novo");
        // Só leitura (--check): não cria nada.
        let l = load_in(Some(t.base.clone()), &t.dir, false);
        assert!(
            l.warnings.is_empty() && !t.file.exists(),
            "{:?}",
            l.warnings
        );
        let l = load_in(Some(t.base.clone()), &t.dir, true);
        assert!(l.warnings.is_empty(), "{:?}", l.warnings);
        assert_eq!(l.config, Config::default());
        let text = std::fs::read_to_string(&t.file).expect("arquivo criado");
        assert!(
            text.contains("interval_ms = 1000") && text.contains("\"discord.exe\""),
            "{text}"
        );
        // O arquivo criado relido dá os mesmos valores.
        assert_eq!(
            load_in(Some(t.base.clone()), &t.dir, true).config,
            Config::default()
        );
    }

    #[test]
    fn gravar_preserva_comentarios_e_o_resto() {
        let t = temp("grava");
        std::fs::create_dir_all(t.file.parent().expect("pasta")).expect("pasta");
        std::fs::write(
            &t.file,
            "# meu comentário\ninterval_ms = 500\ntheme = \"nord\"\n\n[rtss]\nignored = [\"obs64.exe\"]\n\n[colors]\nborder = \"#112233\"\n",
        )
        .expect("escrita");
        let mut l = load_in(Some(t.base.clone()), &t.dir, true);
        assert_eq!(l.config.prefs.interval_ms, 500);
        assert_eq!(l.config.prefs.theme, "nord");
        assert_eq!(l.config.rtss_ignored, vec!["obs64.exe"]);
        assert_eq!(
            l.config.colors,
            vec![("border".to_string(), "#112233".to_string())]
        );
        let mut c = l.config.clone();
        c.prefs.interval_ms = 1500;
        c.prefs.fold_pool = FoldPool::Fold;
        l.save(&c).expect("gravação");
        let text = std::fs::read_to_string(&t.file).expect("leitura");
        assert!(text.contains("# meu comentário"), "{text}");
        assert!(
            text.contains("interval_ms = 1500") && text.contains("fold_pool = \"fold\""),
            "{text}"
        );
        assert!(
            text.contains("obs64.exe") && text.contains("#112233"),
            "{text}"
        );
    }

    #[test]
    fn arquivo_com_erro_abre_com_padroes_e_nao_e_regravado() {
        let t = temp("erro");
        std::fs::create_dir_all(t.file.parent().expect("pasta")).expect("pasta");
        let broken = "interval_ms = = 3\n";
        std::fs::write(&t.file, broken).expect("escrita");
        let mut l = load_in(Some(t.base.clone()), &t.dir, true);
        assert_eq!(l.config, Config::default());
        assert!(l.warnings[0].contains("syntax error"), "{:?}", l.warnings);
        assert!(l.save(&Config::default()).is_err());
        assert_eq!(
            std::fs::read_to_string(&t.file).expect("leitura"),
            broken,
            "edição do usuário intacta"
        );
    }

    #[test]
    fn rtss_que_nao_e_tabela_nao_derruba_a_gravacao() {
        let t = temp("rtss");
        std::fs::create_dir_all(t.file.parent().expect("pasta")).expect("pasta");
        std::fs::write(&t.file, "rtss = \"off\"\ncolors = 123\n").expect("escrita");
        let mut l = load_in(Some(t.base.clone()), &t.dir, true);
        assert!(
            l.warnings
                .iter()
                .any(|w| w.contains("rtss must be a table")),
            "{:?}",
            l.warnings
        );
        assert!(
            l.warnings
                .iter()
                .any(|w| w.contains("colors must be a table")),
            "{:?}",
            l.warnings
        );
        let mut c = l.config.clone();
        c.prefs.interval_ms = 700;
        l.save(&c).expect("gravação sem pânico");
        let text = std::fs::read_to_string(&t.file).expect("leitura");
        assert!(
            text.contains("rtss = \"off\"") && text.contains("interval_ms = 700"),
            "{text}"
        );
    }

    #[test]
    fn caminho_portatil_na_raiz_do_disco() {
        let loc = ConfigDir::portable(PathBuf::from(r"D:\"));
        assert_eq!(loc.file_path(), PathBuf::from(r"D:\config.toml"));
    }

    #[test]
    fn valores_invalidos_ficam_no_padrao_com_aviso() {
        let doc: DocumentMut =
            "interval_ms = -5\ntheme = \"\\u001b[31m\"\nfold_pool = 3\n[colors]\nborder = \"red\"\nnope = \"#000000\"\n"
                .parse()
                .expect("toml");
        let mut w = Vec::new();
        let c = from_doc(&doc, &mut w);
        assert_eq!(c.prefs.interval_ms, DEFAULT_INTERVAL_MS);
        assert_eq!(c.prefs.theme, "default");
        assert_eq!(c.prefs.fold_pool, FoldPool::Auto);
        assert!(c.colors.is_empty());
        assert_eq!(w.len(), 5, "{w:?}");
        // Nada de controle chega à tela pelo aviso.
        assert!(w.iter().all(|x| !x.chars().any(char::is_control)), "{w:?}");
        // Intervalo fora dos limites é ajustado (não recusado).
        let doc: DocumentMut = "interval_ms = 99999".parse().expect("toml");
        assert_eq!(from_doc(&doc, &mut Vec::new()).prefs.interval_ms, 10_000);
    }

    #[test]
    fn store_salva_coalescido_recarrega_e_reverte_em_erro() {
        let t = temp("store");
        std::fs::create_dir_all(t.file.parent().expect("pasta")).expect("pasta");
        std::fs::write(&t.file, "# comentario preservado\ninterval_ms = 500\n").expect("escrita");
        let loc = ConfigDir::roaming(t.base.clone(), t.dir.clone());
        let mut store = Store::from_loaded(loc.load(true));
        assert!(store.writable());
        assert_eq!(store.config().prefs.interval_ms, 500);

        // Coalesce rajada de saves em segundo plano e preserva comentário no drop/flush.
        let mut c1 = store.config().clone();
        c1.prefs.interval_ms = 700;
        assert_eq!(store.save(&c1), None);
        let mut c2 = c1.clone();
        c2.prefs.interval_ms = 900;
        c2.prefs.theme = "nord".into();
        assert_eq!(store.save(&c2), None);
        drop(store);
        let text = std::fs::read_to_string(&t.file).expect("leitura");
        assert!(text.contains("# comentario preservado"), "{text}");
        assert!(
            text.contains("interval_ms = 900") && text.contains("theme = \"nord\""),
            "{text}"
        );

        // Edição externa detectada pelo mtime (garante mtime diferente).
        let mut store = Store::from_loaded(loc.load(false));
        std::thread::sleep(std::time::Duration::from_millis(25));
        std::fs::write(&t.file, "interval_ms = 1200\n").expect("edicao externa");
        assert_eq!(store.check_reload(), Some(StoreEvent::Reloaded));
        assert_eq!(store.config().prefs.interval_ms, 1200);

        // Erro de gravação reverte `config()` para o estado persistido.
        let mut store_ro = Store::from_loaded(Loaded {
            config: Config::default(),
            loc: None,
            warnings: Vec::new(),
            writable: true,
        });
        let bad = Config {
            prefs: Prefs {
                interval_ms: 1500,
                ..Default::default()
            },
            ..Default::default()
        };
        let err = store_ro.save(&bad);
        assert!(matches!(err, Some(StoreEvent::SaveFailed(_))), "{err:?}");
        assert_eq!(store_ro.config().prefs.interval_ms, DEFAULT_INTERVAL_MS);

        // Arquivo com erro (não gravável) ignora `save` silenciosamente.
        let mut nw = Store::in_memory(Config::default());
        assert!(!nw.writable());
        assert_eq!(nw.save(&bad), None);
        assert_eq!(nw.config().prefs.interval_ms, DEFAULT_INTERVAL_MS);
    }

    /// Waits for the background save result.
    fn wait_saved(store: &mut Store) -> Vec<StoreEvent> {
        for _ in 0..500 {
            let ev = store.poll();
            if !ev.is_empty() {
                return ev;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no save result");
    }

    fn worker_running(store: &Store) -> bool {
        store
            .pending
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .running
    }

    /// The `cfg-save` worker exits after its idle time, and a later save starts a new one.
    #[test]
    fn save_worker_exits_idle_and_respawns() {
        let t = temp("idle");
        std::fs::create_dir_all(t.file.parent().expect("folder")).expect("folder");
        std::fs::write(&t.file, "# kept\ninterval_ms = 500\n").expect("write");
        let loc = ConfigDir::roaming(t.base.clone(), t.dir.clone());
        let mut store = Store::from_loaded(loc.load(true));
        store.idle = Duration::from_millis(50);
        let mut c = store.config().clone();
        c.prefs.interval_ms = 700;
        assert_eq!(store.save(&c), None);
        assert_eq!(wait_saved(&mut store), vec![StoreEvent::Saved]);
        for _ in 0..200 {
            if store
                .join
                .as_ref()
                .is_some_and(std::thread::JoinHandle::is_finished)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            store
                .join
                .as_ref()
                .is_some_and(std::thread::JoinHandle::is_finished),
            "worker did not exit"
        );
        assert!(!worker_running(&store));
        c.prefs.interval_ms = 900;
        assert_eq!(store.save(&c), None);
        assert!(worker_running(&store));
        assert_eq!(wait_saved(&mut store), vec![StoreEvent::Saved]);
        drop(store);
        let text = std::fs::read_to_string(&t.file).expect("read");
        assert!(
            text.contains("# kept") && text.contains("interval_ms = 900"),
            "{text}"
        );
    }

    /// A file broken after it was loaded is not overwritten by the worker; a deeply nested
    /// one is parsed on the worker's small stack without overflowing; a deleted one comes back
    /// from the template.
    #[test]
    fn save_rereads_the_file() {
        let t = temp("reread");
        std::fs::create_dir_all(t.file.parent().expect("folder")).expect("folder");
        std::fs::write(&t.file, "interval_ms = 500\n").expect("write");
        let loc = ConfigDir::roaming(t.base.clone(), t.dir.clone());
        let mut store = Store::from_loaded(loc.load(true));
        let broken = "interval_ms = = 3\n";
        std::fs::write(&t.file, broken).expect("write");
        let mut c = store.config().clone();
        c.prefs.interval_ms = 700;
        assert_eq!(store.save(&c), None);
        let ev = wait_saved(&mut store);
        assert!(
            matches!(&ev[..], [StoreEvent::SaveFailed(e)] if e.contains("syntax error")),
            "{ev:?}"
        );
        assert_eq!(store.config().prefs.interval_ms, 500, "rolled back");
        assert_eq!(std::fs::read_to_string(&t.file).expect("read"), broken);
        // Deepest nesting `toml_edit` accepts (saved), then far beyond it (refused): neither
        // overflows the worker's stack.
        for (depth, saved) in [(79, true), (5000, false)] {
            let deep = format!("x = {}{}\n", "[".repeat(depth), "]".repeat(depth));
            std::fs::write(&t.file, &deep).expect("write");
            c.prefs.interval_ms += 100;
            assert_eq!(store.save(&c), None);
            let ev = wait_saved(&mut store);
            assert_eq!(ev == [StoreEvent::Saved], saved, "depth {depth}: {ev:?}");
        }
        std::fs::remove_file(&t.file).expect("remove");
        c.prefs.interval_ms = 1100;
        assert_eq!(store.save(&c), None);
        assert_eq!(wait_saved(&mut store), vec![StoreEvent::Saved]);
        let text = std::fs::read_to_string(&t.file).expect("read");
        assert!(
            text.contains("interval_ms = 1100") && text.contains("\"discord.exe\""),
            "{text}"
        );
    }
}

#[cfg(test)]
mod tests_1_1 {
    use super::*;

    #[test]
    fn idioma_da_interface() {
        use crate::i18n::Lang;
        let read = |s: &str| {
            let doc: DocumentMut = s.parse().expect("toml");
            let mut warn = Vec::new();
            (from_doc(&doc, &mut warn).prefs.language, warn.len())
        };
        assert_eq!(read("language = \"pt-BR\"\n"), (Lang::PtBr, 0));
        assert_eq!(read("language = \"en-US\"\n"), (Lang::EnUs, 0));
        // Código desconhecido: padrão (inglês) e aviso.
        assert_eq!(read("language = \"pt\"\n"), (Lang::EnUs, 1));
        assert_eq!(read("language = 1\n"), (Lang::EnUs, 1));
        // O arquivo da 1ª execução traz a opção e é lido de volta igual.
        let c = Config {
            prefs: Prefs {
                language: Lang::PtBr,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(read(&template(&c)), (Lang::PtBr, 0));
    }

    #[test]
    fn alerta_do_frametime_e_unidade_da_rede() {
        let doc: DocumentMut = "frametime_alert_ms = 16.7\nnet_unit = \"bytes\"\n"
            .parse()
            .expect("toml");
        let mut warn = Vec::new();
        let c = from_doc(&doc, &mut warn);
        assert!(warn.is_empty(), "{warn:?}");
        assert!((c.prefs.frametime_alert_ms - 16.7).abs() < 1e-9 && c.prefs.net_bytes);
        // Inteiro também vale; fora da faixa ou unidade desconhecida: padrão e aviso.
        let doc: DocumentMut = "frametime_alert_ms = 2\nnet_unit = \"kbps\"\n"
            .parse()
            .expect("toml");
        let mut warn = Vec::new();
        let c = from_doc(&doc, &mut warn);
        assert_eq!(warn.len(), 2, "{warn:?}");
        assert_eq!(c.prefs.frametime_alert_ms, DEFAULT_FRAMETIME_ALERT_MS);
        assert!(!c.prefs.net_bytes);
        // O arquivo criado na 1ª execução traz as duas opções e é lido de volta igual.
        let t = template(&Config::default());
        let back = from_doc(&t.parse().expect("modelo"), &mut Vec::new());
        assert_eq!(back, Config::default());
    }

    #[test]
    fn modo_debug_no_config() {
        let read = |s: &str| {
            let doc: DocumentMut = s.parse().expect("toml");
            let mut warn = Vec::new();
            (from_doc(&doc, &mut warn).prefs.debug, warn.len())
        };
        assert_eq!(read(""), (false, 0));
        assert_eq!(read("debug = true\n"), (true, 0));
        assert_eq!(read("debug = false\n"), (false, 0));
        assert_eq!(read("debug = 1\n"), (false, 1));
        let c = Config {
            prefs: Prefs {
                debug: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(read(&template(&c)), (true, 0));
    }

    #[test]
    fn show_game_no_config() {
        let read = |s: &str| {
            let doc: DocumentMut = s.parse().expect("toml");
            let mut warn = Vec::new();
            (from_doc(&doc, &mut warn).prefs.show_game, warn.len())
        };
        assert_eq!(read(""), (true, 0));
        assert_eq!(read("show_game = false\n"), (false, 0));
        assert_eq!(read("show_game = true\n"), (true, 0));
        assert_eq!(read("show_game = \"no\"\n"), (true, 1));
        let c = Config {
            prefs: Prefs {
                show_game: false,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(read(&template(&c)), (false, 0));
    }

    #[test]
    fn graph_window_no_config() {
        let read = |s: &str| {
            let doc: DocumentMut = s.parse().expect("toml");
            let mut warn = Vec::new();
            (from_doc(&doc, &mut warn).prefs.graph_window, warn.len())
        };
        assert_eq!(read(""), (GraphWindow::Auto, 0));
        assert_eq!(read("graph_window = \"auto\"\n"), (GraphWindow::Auto, 0));
        assert_eq!(read("graph_window = \"1m\"\n"), (GraphWindow::Min1, 0));
        assert_eq!(read("graph_window = \"5 min\"\n"), (GraphWindow::Min5, 0));
        assert_eq!(read("graph_window = \"15m\"\n"), (GraphWindow::Min15, 0));
        assert_eq!(read("graph_window = \"30m\"\n"), (GraphWindow::Auto, 1));
        assert_eq!(read("graph_window = 5\n"), (GraphWindow::Auto, 1));
        let c = Config {
            prefs: Prefs {
                graph_window: GraphWindow::Min5,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(read(&template(&c)), (GraphWindow::Min5, 0));
    }

    #[test]
    fn event_alert_thresholds_no_config() {
        let doc: DocumentMut =
            "cpu_temp_alert_c = 85\ngpu_temp_alert_c = 0\nfps_drop_alert_pct = 40\n"
                .parse()
                .expect("toml");
        let mut warn = Vec::new();
        let c = from_doc(&doc, &mut warn);
        assert!(warn.is_empty(), "{warn:?}");
        assert_eq!(
            (
                c.prefs.cpu_temp_alert_c,
                c.prefs.gpu_temp_alert_c,
                c.prefs.fps_drop_alert_pct
            ),
            (85, 0, 40)
        );
        // Out of range or wrong type: defaults + 3 warnings.
        let bad: DocumentMut =
            "cpu_temp_alert_c = 30\ngpu_temp_alert_c = 200\nfps_drop_alert_pct = 5\n"
                .parse()
                .expect("toml");
        let mut warn = Vec::new();
        let c2 = from_doc(&bad, &mut warn);
        assert_eq!(warn.len(), 3, "{warn:?}");
        assert_eq!(
            (
                c2.prefs.cpu_temp_alert_c,
                c2.prefs.gpu_temp_alert_c,
                c2.prefs.fps_drop_alert_pct
            ),
            (
                DEFAULT_CPU_TEMP_ALERT_C,
                DEFAULT_GPU_TEMP_ALERT_C,
                DEFAULT_FPS_DROP_ALERT_PCT
            )
        );
        // Template round-trips custom values cleanly.
        let back = from_doc(&template(&c).parse().expect("tpl"), &mut Vec::new());
        assert_eq!(
            (
                back.prefs.cpu_temp_alert_c,
                back.prefs.gpu_temp_alert_c,
                back.prefs.fps_drop_alert_pct
            ),
            (85, 0, 40)
        );
    }

    #[test]
    fn proc_net_cols_in_the_config() {
        let read = |s: &str| {
            let doc: DocumentMut = s.parse().expect("toml");
            let mut warn = Vec::new();
            (from_doc(&doc, &mut warn).prefs.proc_net_cols, warn.len())
        };
        assert_eq!(read(""), (true, 0));
        assert_eq!(read("proc_net_cols = false\n"), (false, 0));
        assert_eq!(read("proc_net_cols = 1\n"), (true, 1));
        let c = Config {
            prefs: Prefs {
                proc_net_cols: false,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(read(&template(&c)), (false, 0));
    }

    #[test]
    fn proc_conns_col_no_config() {
        let read = |s: &str| {
            let doc: DocumentMut = s.parse().expect("toml");
            let mut warn = Vec::new();
            (from_doc(&doc, &mut warn).prefs.proc_conns_col, warn.len())
        };
        assert_eq!(read(""), (false, 0));
        assert_eq!(read("proc_conns_col = true\n"), (true, 0));
        assert_eq!(read("proc_conns_col = \"yes\"\n"), (false, 1));
        let c = Config {
            prefs: Prefs {
                proc_conns_col: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(read(&template(&c)), (true, 0));
    }
}

#[cfg(test)]
mod properties {
    use super::*;
    use crate::i18n::Lang;
    use crate::ui::glyphs::Symbols;
    use proptest::prelude::*;
    use proptest::sample::select;

    fn temp_alert() -> impl Strategy<Value = u32> {
        prop_oneof![Just(0), TEMP_ALERT_RANGE]
    }

    /// Any valid configuration. The struct literals name every field, so a new option does not
    /// compile until it is generated here (and then has to survive the round trip).
    fn config() -> impl Strategy<Value = Config> {
        let flags = proptest::array::uniform14(any::<bool>());
        let choices = (
            1..=100u64,
            select(vec!["default", "nord", "mono", crate::ui::theme::AUTO]),
            select(vec![FoldPool::Auto, FoldPool::Fold, FoldPool::Expand]),
            select(vec![
                Symbols::Auto,
                Symbols::Sixel,
                Symbols::Braille,
                Symbols::Block,
            ]),
            select(vec![Lang::EnUs, Lang::PtBr]),
            select(vec![
                GraphWindow::Auto,
                GraphWindow::Min1,
                GraphWindow::Min5,
                GraphWindow::Min15,
            ]),
        );
        let limits = (
            FRAMETIME_ALERT_RANGE,
            temp_alert(),
            temp_alert(),
            prop_oneof![Just(0), FPS_DROP_ALERT_RANGE],
            proptest::option::of([-4000..4000i32, -4000..4000i32, 1..4000i32, 1..4000i32]),
        );
        (flags, choices, limits).prop_map(|(f, c, l)| Config {
            prefs: Prefs {
                interval_ms: clamp_interval(c.0 * crate::engine::STEP_MS),
                theme: c.1.into(),
                fold_pool: c.2,
                show_game: f[0],
                frametime_alert_ms: l.0,
                net_bytes: f[1],
                mouse: f[2],
                start_maximized: f[3],
                graph_symbols: c.3,
                color_usage_pct: f[4],
                language: c.4,
                check_updates: f[5],
                debug: f[6],
                proc_user_col: f[7],
                proc_disk_col: f[8],
                proc_conns_col: f[9],
                proc_net_cols: f[10],
                proc_path_col: f[11],
                graph_window: c.5,
                cpu_temp_alert_c: l.1,
                gpu_temp_alert_c: l.2,
                fps_drop_alert_pct: l.3,
            },
            rtss_ignored: Config::default().rtss_ignored,
            colors: Vec::new(),
            remember_window: f[12],
            window_rect: l.4.map(|[x, y, w, h]| [x, y, x + w, y + h]),
        })
    }

    proptest! {
        /// Whatever the interface saves is read back: over an existing file, and in the file
        /// written on the first run.
        #[test]
        fn any_configuration_survives_save_and_load(c in config()) {
            let mut doc: DocumentMut = template(&Config::default()).parse().expect("template");
            update_doc(&mut doc, &c);
            let saved: DocumentMut = doc.to_string().parse().expect("saved file");
            let mut warn = Vec::new();
            prop_assert_eq!(from_doc(&saved, &mut warn), c.clone());
            prop_assert!(warn.is_empty(), "{:?}", warn);

            let first: DocumentMut = template(&c).parse().expect("first file");
            // The window position is not part of the first file.
            let c = Config { window_rect: None, ..c };
            prop_assert_eq!(from_doc(&first, &mut warn), c);
        }
    }
}
