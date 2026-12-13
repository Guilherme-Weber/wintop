//! Graph and meter glyph sets (`graph_symbols` in `config.toml`).
//!
//! Widgets draw in braille (U+2800) like btop by default — supported natively by the bundled
//! portable Windows Terminal and its Cascadia Mono font (ADR 0009). Users running in another
//! terminal can still switch to eighth-blocks (`graph_symbols = "block"`).

use std::cell::Cell;

/// Glyph set active for graph and bar widgets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Glyphs {
    /// Braille: 2 samples per cell and 4 levels per row.
    #[default]
    Braille,
    /// Eighth-blocks (`▁▂▃▄▅▆▇█`): 1 cell per 2 samples and 8 levels per row.
    Eighths,
    /// Half-blocks (`▄ █`): 2 levels per row (kept for block widget tests).
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "half-block rendering path kept for block widget unit tests"
        )
    )]
    Halves,
}

/// User preference in `config.toml` (`graph_symbols`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Symbols {
    /// Braille (supported natively by Windows Terminal and Cascadia Mono).
    #[default]
    Auto,
    /// Pixel-resolution Sixel graphs (falls back to braille on modals or terminals without Sixel).
    Sixel,
    Braille,
    Block,
}

impl Symbols {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Sixel => "sixel",
            Self::Braille => "braille",
            Self::Block => "block",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "auto" => Some(Self::Auto),
            "sixel" => Some(Self::Sixel),
            "braille" => Some(Self::Braille),
            "block" => Some(Self::Block),
            _ => None,
        }
    }
}

thread_local! {
    static CURRENT: Cell<Glyphs> = const { Cell::new(Glyphs::Braille) };
}

/// Active glyph set on the UI thread (test threads default to braille).
pub fn get() -> Glyphs {
    CURRENT.with(Cell::get)
}

pub fn set(g: Glyphs) {
    CURRENT.with(|c| c.set(g));
}

/// Resolves a `graph_symbols` preference at runtime (from `F2` Options or `config.toml` reload).
pub fn resolve_live(pref: Symbols, auto_default: Glyphs) -> Glyphs {
    match pref {
        Symbols::Auto => auto_default,
        Symbols::Sixel | Symbols::Braille => Glyphs::Braille,
        Symbols::Block => Glyphs::Eighths,
    }
}

/// Resolves startup glyph selection and returns a short note for the debug log.
pub fn prepare(pref: Symbols) -> (Glyphs, &'static str) {
    match pref {
        Symbols::Auto => (Glyphs::Braille, "braille (auto)"),
        Symbols::Sixel => (Glyphs::Braille, "sixel (config, braille fallback)"),
        Symbols::Braille => (Glyphs::Braille, "braille (config)"),
        Symbols::Block => (Glyphs::Eighths, "eighths (config)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nomes_da_opcao() {
        for s in [
            Symbols::Auto,
            Symbols::Sixel,
            Symbols::Braille,
            Symbols::Block,
        ] {
            assert_eq!(Symbols::from_name(s.name()), Some(s));
        }
        assert_eq!(Symbols::from_name("ascii"), None);
    }

    #[test]
    fn prepare_and_resolve_live_map_preferences() {
        assert_eq!(prepare(Symbols::Auto).0, Glyphs::Braille);
        assert_eq!(prepare(Symbols::Sixel).0, Glyphs::Braille);
        assert_eq!(prepare(Symbols::Braille).0, Glyphs::Braille);
        assert_eq!(prepare(Symbols::Block).0, Glyphs::Eighths);
        assert_eq!(
            resolve_live(Symbols::Block, Glyphs::Braille),
            Glyphs::Eighths
        );
        assert_eq!(
            resolve_live(Symbols::Auto, Glyphs::Braille),
            Glyphs::Braille
        );
    }
}
