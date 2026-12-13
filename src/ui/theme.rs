//! Temas de cor (Etapa 7): paletas prontas, troca com a tecla `t` e cores avulsas do
//! `config.toml` (`[colors]`).
//!
//! O tema atual fica num `thread_local` da thread da interface (o desenho é single-thread; os
//! testes de snapshot, em threads próprias, usam o padrão). A falha continua vermelha em todos
//! os temas (regra do projeto: métrica sem dado = vermelho com a causa).

use std::cell::Cell;

use ratatui::style::Color;

/// Todas as cores da interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub name: &'static str,
    /// Optional terminal viewport background (`OSC 11`); `None` keeps the terminal default.
    pub bg: Option<Color>,
    pub border: Color,
    pub title: Color,
    pub text: Color,
    pub label: Color,
    /// Destaque semântico para valores principais (clocks, potência, link PCIe, flags).
    pub accent: Color,
    /// Estado positivo/saudável (all OK, virt enabled, throttle none, SMART OK).
    pub ok: Color,
    /// Atenção sem ser falha (throttle ativo, temperatura elevada, limitado pela GPU).
    pub warn: Color,
    pub neutral: Color,
    pub fail: Color,
    pub selected: Color,
    pub dim: Color,
    pub net_send: Color,
    pub net_recv: Color,
    pub fps: Color,
    pub frametime: Color,
    /// Picos do frametime (acima de `frametime_alert_ms`).
    pub frametime_spike: Color,
    /// FPS acima da taxa de atualização do monitor e abaixo de 30.
    pub fps_over: Color,
    pub fps_low: Color,
    pub encode: Color,
    pub decode: Color,
    pub ram_in_use: Color,
    pub ram_compressed: Color,
    /// Espaço livre do disco abaixo de 10% (laranja).
    pub disk_low: Color,
    pub ram_modified: Color,
    pub ram_standby: Color,
    pub game: Color,
    pub vram_app: Color,
    pub vram_compositor: Color,
    pub vram_browser: Color,
    pub vram_system: Color,
    pub vram_kernel: Color,
    /// Gradiente dos medidores e gráficos (baixo, meio, alto).
    pub low: Color,
    pub mid: Color,
    pub high: Color,
}

const fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const DEFAULT: Theme = Theme {
    name: "default",
    bg: None,
    border: Color::Rgb(75, 82, 99),
    title: Color::Rgb(220, 224, 232),
    text: Color::Rgb(200, 204, 212),
    label: Color::Rgb(127, 133, 148),
    accent: rgb(0x93C5FD),
    ok: rgb(0x34D399),
    warn: rgb(0xFBBF24),
    neutral: Color::Rgb(108, 112, 128),
    fail: Color::Rgb(235, 80, 80),
    selected: Color::Rgb(48, 54, 70),
    // Trilha vazia dos medidores mais apagada que o topo do gradiente (cheio nunca parece vazio).
    dim: Color::Rgb(42, 44, 54),
    net_send: Color::Rgb(164, 114, 174),
    net_recv: Color::Rgb(56, 208, 255),
    // Cores do jogo escolhidas pelo usuário (2026-11-22).
    fps: rgb(0x108981),
    frametime: rgb(0x8386F1),
    frametime_spike: rgb(0xFF8A65),
    fps_over: rgb(0x60A5FA),
    fps_low: rgb(0xFF8A65),
    encode: Color::Rgb(86, 194, 214),
    decode: Color::Rgb(176, 132, 224),
    ram_in_use: Color::Rgb(78, 184, 176),
    ram_compressed: Color::Rgb(157, 124, 216),
    disk_low: rgb(0xFB923C),
    ram_modified: rgb(0xD4B85A),
    ram_standby: Color::Rgb(58, 72, 102),
    game: Color::Rgb(224, 138, 60),
    vram_app: Color::Rgb(78, 184, 176),
    vram_compositor: Color::Rgb(157, 124, 216),
    vram_browser: Color::Rgb(92, 156, 230),
    vram_system: Color::Rgb(154, 160, 176),
    vram_kernel: Color::Rgb(138, 132, 88),
    // Gradiente escolhido pelo usuário (2026-11-22): índigo escuro embaixo → violeta → coral
    // no alto.
    low: rgb(0x1E1B4B),
    mid: rgb(0x7E57C2),
    high: rgb(0xFF8A65),
};

const NORD: Theme = Theme {
    name: "nord",
    bg: None,
    border: rgb(0x4c566a),
    title: rgb(0xeceff4),
    text: rgb(0xd8dee9),
    label: rgb(0x81a1c1),
    accent: rgb(0x88c0d0),
    ok: rgb(0xa3be8c),
    warn: rgb(0xebcb8b),
    neutral: rgb(0x616e88),
    fail: rgb(0xbf616a),
    selected: rgb(0x3b4252),
    dim: rgb(0x3b4252),
    net_send: rgb(0xb48ead),
    net_recv: rgb(0x88c0d0),
    fps: rgb(0xa3be8c),
    frametime: rgb(0xebcb8b),
    frametime_spike: rgb(0xbf616a),
    fps_over: rgb(0x616e88),
    fps_low: rgb(0xbf616a),
    encode: rgb(0x8fbcbb),
    decode: rgb(0xb48ead),
    ram_in_use: rgb(0x88c0d0),
    ram_compressed: rgb(0xb48ead),
    disk_low: rgb(0xd08770),
    ram_modified: rgb(0xebcb8b),
    ram_standby: rgb(0x4c5e78),
    game: rgb(0xd08770),
    vram_app: rgb(0x8fbcbb),
    vram_compositor: rgb(0xb48ead),
    vram_browser: rgb(0x81a1c1),
    vram_system: rgb(0x7b88a1),
    vram_kernel: rgb(0xa89a6a),
    low: rgb(0xa3be8c),
    mid: rgb(0xebcb8b),
    high: rgb(0xbf616a),
};

const GRUVBOX: Theme = Theme {
    name: "gruvbox",
    bg: None,
    border: rgb(0x504945),
    title: rgb(0xfbf1c7),
    text: rgb(0xebdbb2),
    label: rgb(0xa89984),
    accent: rgb(0x83a598),
    ok: rgb(0xb8bb26),
    warn: rgb(0xfabd2f),
    neutral: rgb(0x7c6f64),
    fail: rgb(0xfb4934),
    selected: rgb(0x3c3836),
    dim: rgb(0x3c3836),
    net_send: rgb(0xb16286),
    net_recv: rgb(0x8ec07c),
    fps: rgb(0xb8bb26),
    frametime: rgb(0xfabd2f),
    frametime_spike: rgb(0xfb4934),
    fps_over: rgb(0x7c6f64),
    fps_low: rgb(0xfb4934),
    encode: rgb(0x8ec07c),
    decode: rgb(0xd3869b),
    ram_in_use: rgb(0x8ec07c),
    ram_compressed: rgb(0xd3869b),
    disk_low: rgb(0xfe8019),
    ram_modified: rgb(0xd79921),
    ram_standby: rgb(0x3a5d60),
    game: rgb(0xfe8019),
    vram_app: rgb(0x8ec07c),
    vram_compositor: rgb(0xd3869b),
    vram_browser: rgb(0x83a598),
    vram_system: rgb(0xa89984),
    vram_kernel: rgb(0xd79921),
    low: rgb(0xb8bb26),
    mid: rgb(0xfabd2f),
    high: rgb(0xfb4934),
};

const DRACULA: Theme = Theme {
    name: "dracula",
    bg: None,
    border: rgb(0x44475a),
    title: rgb(0xf8f8f2),
    text: rgb(0xe2e2dc),
    label: rgb(0x8b95c9),
    accent: rgb(0x8be9fd),
    ok: rgb(0x50fa7b),
    warn: rgb(0xf1fa8c),
    neutral: rgb(0x6272a4),
    fail: rgb(0xff5555),
    selected: rgb(0x44475a),
    dim: rgb(0x343746),
    net_send: rgb(0xc96fa6),
    net_recv: rgb(0x8be9fd),
    fps: rgb(0x50fa7b),
    frametime: rgb(0xffb86c),
    frametime_spike: rgb(0xff5555),
    fps_over: rgb(0x6272a4),
    fps_low: rgb(0xff5555),
    encode: rgb(0x8be9fd),
    decode: rgb(0xbd93f9),
    ram_in_use: rgb(0x8be9fd),
    ram_compressed: rgb(0xbd93f9),
    disk_low: rgb(0xffb86c),
    ram_modified: rgb(0xf1fa8c),
    ram_standby: rgb(0x485278),
    game: rgb(0xffb86c),
    vram_app: rgb(0x50fa7b),
    vram_compositor: rgb(0xbd93f9),
    vram_browser: rgb(0x8be9fd),
    vram_system: rgb(0x6272a4),
    vram_kernel: rgb(0xf1fa8c),
    low: rgb(0x50fa7b),
    mid: rgb(0xf1fa8c),
    high: rgb(0xff5555),
};

/// Tons de cinza; só a falha mantém a cor (vermelho).
const MONO: Theme = Theme {
    name: "mono",
    bg: None,
    border: rgb(0x555555),
    title: rgb(0xf0f0f0),
    text: rgb(0xd0d0d0),
    label: rgb(0x8a8a8a),
    accent: rgb(0xe8e8e8),
    ok: rgb(0xd0d0d0),
    warn: rgb(0xf0f0f0),
    neutral: rgb(0x707070),
    fail: rgb(0xeb5050),
    selected: rgb(0x333333),
    dim: rgb(0x3a3a3a),
    net_send: rgb(0x9a9a9a),
    net_recv: rgb(0xe0e0e0),
    fps: rgb(0xd8d8d8),
    frametime: rgb(0xa8a8a8),
    frametime_spike: rgb(0xeb5050),
    fps_over: rgb(0x707070),
    fps_low: rgb(0xeb5050),
    encode: rgb(0xc0c0c0),
    decode: rgb(0x909090),
    ram_in_use: rgb(0xc8c8c8),
    ram_compressed: rgb(0xb4b4b4),
    disk_low: rgb(0xf0f0f0),
    ram_modified: rgb(0xa0a0a0),
    ram_standby: rgb(0x585858),
    game: rgb(0xffffff),
    vram_app: rgb(0xc8c8c8),
    vram_compositor: rgb(0xa8a8a8),
    vram_browser: rgb(0x909090),
    vram_system: rgb(0x787878),
    vram_kernel: rgb(0x606060),
    low: rgb(0x8a8a8a),
    mid: rgb(0xb8b8b8),
    high: rgb(0xffffff),
};

pub const LIGHT: Theme = Theme {
    name: "light",
    bg: Some(rgb(0xF8FAFC)),
    border: rgb(0x9CA3AF),
    title: rgb(0x111827),
    text: rgb(0x1F2937),
    label: rgb(0x4B5563),
    accent: rgb(0x1D4ED8),
    ok: rgb(0x047857),
    warn: rgb(0xB45309),
    neutral: rgb(0x6B7280),
    fail: rgb(0xC82829),
    selected: rgb(0xDBEAFE),
    dim: rgb(0xE2E8F0),
    net_send: rgb(0x7E22CE),
    net_recv: rgb(0x0369A1),
    fps: rgb(0x0F766E),
    frametime: rgb(0x4338CA),
    frametime_spike: rgb(0xC2410C),
    fps_over: rgb(0x1D4ED8),
    fps_low: rgb(0xC2410C),
    encode: rgb(0x0E7490),
    decode: rgb(0x6D28D9),
    ram_in_use: rgb(0x0F766E),
    ram_compressed: rgb(0x6D28D9),
    disk_low: rgb(0xC2410C),
    ram_modified: rgb(0xA16207),
    ram_standby: rgb(0x1D4ED8),
    game: rgb(0x047857),
    vram_app: rgb(0x1D4ED8),
    vram_compositor: rgb(0x047857),
    vram_browser: rgb(0xB45309),
    vram_system: rgb(0x6D28D9),
    vram_kernel: rgb(0x4B5563),
    low: rgb(0x047857),
    mid: rgb(0xB45309),
    high: rgb(0xC82829),
};

/// Temas prontos, na ordem da tecla `t`.
pub const ALL: [Theme; 6] = [DEFAULT, NORD, GRUVBOX, DRACULA, LIGHT, MONO];

/// Theme name that follows the terminal background detected via `OSC 11` (`light` on light
/// backgrounds, `default` on dark or undetected backgrounds).
pub const AUTO: &str = "auto";

const CYCLE: [&str; 7] = [
    "default", "nord", "gruvbox", "dracula", "light", "mono", AUTO,
];

thread_local! {
    static CURRENT: Cell<Theme> = const { Cell::new(DEFAULT) };
    static BG_LIGHT: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Records the terminal background polarity detected via `OSC 11` on startup (used by `theme = "auto"`).
pub fn set_terminal_bg_light(light: Option<bool>) {
    BG_LIGHT.with(|c| c.set(light));
}

/// Tema atual (da thread da interface).
pub fn th() -> Theme {
    CURRENT.with(Cell::get)
}

pub fn set(t: Theme) {
    CURRENT.with(|c| c.set(t));
}

pub fn exists(name: &str) -> bool {
    name == AUTO || ALL.iter().any(|t| t.name == name)
}

/// `NO_COLOR` (https://no-color.org/): presente e não vazio pede paleta monocromática.
pub fn no_color() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
}

impl Theme {
    /// Paleta monocromática (`mono` direto ou imposto por `NO_COLOR` na partida).
    pub fn is_mono(self) -> bool {
        self.name == "mono"
    }

    /// Optional `(r, g, b)` terminal background requested by this theme (`Some` for `light`).
    pub fn bg_rgb(self) -> Option<(u8, u8, u8)> {
        match self.bg {
            Some(Color::Rgb(r, g, b)) => Some((r, g, b)),
            _ => None,
        }
    }
}

/// Tema pelo nome (padrão se não existir), com as cores avulsas do config aplicadas.
pub fn build(name: &str, overrides: &[(String, String)]) -> Theme {
    let resolved = if name == AUTO {
        if BG_LIGHT.with(Cell::get) == Some(true) {
            "light"
        } else {
            "default"
        }
    } else {
        name
    };
    let mut t = ALL
        .iter()
        .copied()
        .find(|t| t.name == resolved)
        .unwrap_or(DEFAULT);
    for (k, hex) in overrides {
        if let (Some(c), Some(slot)) = (parse_hex(hex), slot(&mut t, k)) {
            *slot = c;
        }
    }
    t
}

/// Como `build`, mas com `no_color` ativo usa o tema `mono` (respeita `NO_COLOR`).
pub fn build_with_no_color(name: &str, overrides: &[(String, String)], no_color: bool) -> Theme {
    if no_color {
        MONO
    } else {
        build(name, overrides)
    }
}

/// Next color theme in the list.
pub fn next(name: &str) -> &'static str {
    let i = CYCLE.iter().position(|&n| n == name).unwrap_or(0);
    CYCLE[(i + 1) % CYCLE.len()]
}

/// Previous color theme in the list.
pub fn prev(name: &str) -> &'static str {
    let i = CYCLE.iter().position(|&n| n == name).unwrap_or(0);
    CYCLE[(i + CYCLE.len() - 1) % CYCLE.len()]
}

/// `#rrggbb` → cor.
pub fn parse_hex(s: &str) -> Option<Color> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some(rgb(v))
}

/// Cor do tema que o `[colors]` do `config.toml` pode trocar.
type Slot = fn(&mut Theme) -> &mut Color;

/// Nome de cada cor trocável e o campo do tema: a única lista (validação do config, troca da cor
/// e o comentário do modelo do `config.toml`, conferido no teste).
const SLOTS: &[(&str, Slot)] = &[
    ("border", |t| &mut t.border),
    ("title", |t| &mut t.title),
    ("text", |t| &mut t.text),
    ("label", |t| &mut t.label),
    ("accent", |t| &mut t.accent),
    ("ok", |t| &mut t.ok),
    ("warn", |t| &mut t.warn),
    ("neutral", |t| &mut t.neutral),
    ("fail", |t| &mut t.fail),
    ("selected", |t| &mut t.selected),
    ("dim", |t| &mut t.dim),
    ("net_send", |t| &mut t.net_send),
    ("net_recv", |t| &mut t.net_recv),
    ("fps", |t| &mut t.fps),
    ("frametime", |t| &mut t.frametime),
    ("frametime_spike", |t| &mut t.frametime_spike),
    ("fps_over", |t| &mut t.fps_over),
    ("fps_low", |t| &mut t.fps_low),
    ("encode", |t| &mut t.encode),
    ("decode", |t| &mut t.decode),
    ("ram_in_use", |t| &mut t.ram_in_use),
    ("ram_compressed", |t| &mut t.ram_compressed),
    ("disk_low", |t| &mut t.disk_low),
    ("ram_modified", |t| &mut t.ram_modified),
    ("ram_standby", |t| &mut t.ram_standby),
    ("game", |t| &mut t.game),
    ("vram_app", |t| &mut t.vram_app),
    ("vram_compositor", |t| &mut t.vram_compositor),
    ("vram_browser", |t| &mut t.vram_browser),
    ("vram_system", |t| &mut t.vram_system),
    ("vram_kernel", |t| &mut t.vram_kernel),
    ("low", |t| &mut t.low),
    ("mid", |t| &mut t.mid),
    ("high", |t| &mut t.high),
];

pub fn is_color_name(name: &str) -> bool {
    SLOTS.iter().any(|(n, _)| *n == name)
}

fn slot<'a>(t: &'a mut Theme, name: &str) -> Option<&'a mut Color> {
    SLOTS.iter().find(|(n, _)| *n == name).map(|(_, f)| f(t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzz_cor_hex() {
        crate::fuzz::run_text("cor_hex", &["#1a2b3c", "#FFFFFF"], 16, |s| {
            if parse_hex(s).is_some() {
                assert!(s.len() == 7 && s.starts_with('#'));
                assert!(s[1..].bytes().all(|b| b.is_ascii_hexdigit()));
            }
        });
    }

    #[test]
    fn cores_avulsas_e_ciclo() {
        assert_eq!(parse_hex("#4b5263"), Some(Color::Rgb(0x4b, 0x52, 0x63)));
        assert_eq!(parse_hex("4b5263"), None);
        assert_eq!(parse_hex("#4b526"), None);
        assert_eq!(parse_hex("#gg0000"), None);
        let t = build(
            "nord",
            &[
                ("border".into(), "#010203".into()),
                ("x".into(), "#000000".into()),
            ],
        );
        assert_eq!(t.border, Color::Rgb(1, 2, 3));
        assert_eq!(t.title, NORD.title);
        assert_eq!(build("nenhum", &[]), DEFAULT);
        assert_eq!(next("default"), "nord");
        assert_eq!(next("dracula"), "light");
        assert_eq!(next("mono"), "auto");
        assert_eq!(next("auto"), "default");
        assert!(exists("light") && exists("auto"));
        set_terminal_bg_light(Some(true));
        assert_eq!(build("auto", &[]).name, "light");
        set_terminal_bg_light(Some(false));
        assert_eq!(build("auto", &[]).name, "default");
        set_terminal_bg_light(None);
        assert_eq!(build("auto", &[]).name, "default");
        // A falha é avermelhada em todos os temas.
        for t in ALL {
            let Color::Rgb(r, g, b) = t.fail else {
                panic!("{t:?}")
            };
            assert!(r > 180 && g < 120 && b < 120, "{}", t.name);
        }
        // `NO_COLOR` impõe paleta monocromática mesmo sobre tema colorido e overrides.
        assert_eq!(
            build_with_no_color("dracula", &[("border".into(), "#ff0000".into())], true),
            MONO
        );
        assert_eq!(build_with_no_color("nord", &[], false), NORD);
        // Cada nome aponta para um campo próprio (uma linha copiada apontaria dois nomes para
        // a mesma cor) e está documentado no modelo do `config.toml`.
        let mut t = DEFAULT;
        for (i, (_, f)) in SLOTS.iter().enumerate() {
            *f(&mut t) = Color::Rgb(0, 0, i as u8);
        }
        let template = crate::config::template_text();
        for (i, (name, _)) in SLOTS.iter().enumerate() {
            assert!(is_color_name(name), "{name}");
            assert_eq!(
                slot(&mut t, name).copied(),
                Some(Color::Rgb(0, 0, i as u8)),
                "{name}"
            );
            assert!(
                template.contains(name),
                "{name} fora do comentário do config.toml"
            );
        }
        assert!(!is_color_name("desconhecida"));
        assert!(slot(&mut t, "desconhecida").is_none());
    }
}
