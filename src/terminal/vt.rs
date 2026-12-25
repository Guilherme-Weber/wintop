//! Modern VT output helpers for Windows Terminal (and compatible emulators):
//! - `OSC 9;4`: native Windows taskbar progress indicator (normal %, indeterminate, error, hidden);
//! - `OSC 52`: write-only clipboard copy (zero external dependencies, sanitized, size-capped).
//!
//! Note on Kitty keyboard protocol: on Windows, `crossterm` reads Win32 `INPUT_RECORD` structs
//! (`ReadConsoleInputW`) tunneled losslessly over ConPTY `win32-input-mode` (`?9001`), so `Esc`
//! and modifiers already arrive disambiguated with zero delay without emitting `CSI > 1 u`.

use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};

/// Maximum UTF-8 byte length accepted by `OSC 52` clipboard writes.
pub const MAX_CLIPBOARD_BYTES: usize = 4096;

/// Windows Terminal taskbar progress state (`OSC 9;4;<state>;<pct> ST`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskbarProgress {
    /// Remove the progress indicator (`9;4;0;0`).
    #[default]
    Hidden,
    /// Determinate green progress bar `0..=100` (`9;4;1;<pct>`).
    Normal(u8),
    /// Red error indicator `0..=100` (`9;4;2;<pct>`).
    Error(u8),
    /// Indeterminate pulsing bar (`9;4;3;0`).
    Indeterminate,
}

impl TaskbarProgress {
    fn encode_key(self) -> u16 {
        match self {
            Self::Hidden => 0,
            Self::Normal(p) => (1 << 8) | u16::from(p.min(100)),
            Self::Error(p) => (2 << 8) | u16::from(p.min(100)),
            Self::Indeterminate => 3 << 8,
        }
    }
}

/// Formats the `OSC 9;4` escape sequence for `state`.
pub fn taskbar_progress_seq(state: TaskbarProgress) -> String {
    match state {
        TaskbarProgress::Hidden => "\x1b]9;4;0;0\x1b\\".into(),
        TaskbarProgress::Normal(p) => format!("\x1b]9;4;1;{}\x1b\\", p.min(100)),
        TaskbarProgress::Error(p) => format!("\x1b]9;4;2;{}\x1b\\", p.min(100)),
        TaskbarProgress::Indeterminate => "\x1b]9;4;3;0\x1b\\".into(),
    }
}

static LAST_TASKBAR: AtomicU16 = AtomicU16::new(0);

/// Emits `OSC 9;4` to stdout only when the taskbar progress state actually changes.
pub fn set_taskbar_progress(state: TaskbarProgress) {
    let key = state.encode_key();
    if LAST_TASKBAR.swap(key, Ordering::Relaxed) == key {
        return;
    }
    if !std::io::stdout().is_terminal() {
        return;
    }
    let seq = taskbar_progress_seq(state);
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

/// Unconditionally clears any active taskbar progress bar (safe to call on exit and panic hook).
pub fn clear_taskbar_progress() {
    set_taskbar_progress(TaskbarProgress::Hidden);
}

static LAST_TERMINAL_BG: AtomicU32 = AtomicU32::new(0);

/// Formats the `OSC 11` (set) or `OSC 111` (reset) escape sequence for the terminal background.
pub fn terminal_bg_seq(bg: Option<(u8, u8, u8)>) -> String {
    match bg {
        Some((r, g, b)) => format!("\x1b]11;#{r:02x}{g:02x}{b:02x}\x1b\\"),
        None => "\x1b]111\x1b\\".into(),
    }
}

/// Applies or resets the terminal viewport background color via `OSC 11` / `OSC 111` (deduplicated
/// so steady-state frames write nothing).
pub fn set_terminal_bg(bg: Option<(u8, u8, u8)>) {
    let key = match bg {
        Some((r, g, b)) => 0x0100_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
        None => 0,
    };
    if LAST_TERMINAL_BG.swap(key, Ordering::Relaxed) == key {
        return;
    }
    if !std::io::stdout().is_terminal() {
        return;
    }
    let seq = terminal_bg_seq(bg);
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

/// Whether the background color is wintop's.
#[cfg(test)]
pub fn terminal_bg_is_set() -> bool {
    LAST_TERMINAL_BG.load(Ordering::Relaxed) != 0
}

/// Restores the terminal's original background color (`OSC 111`), safe to call on exit and panic.
pub fn reset_terminal_bg() {
    set_terminal_bg(None);
}

/// Standard RFC 4648 Base64 encoder (zero dependencies).
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let (chunks, rem) = input.as_chunks::<3>();
    for chunk in chunks {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(TABLE[(n & 0x3F) as usize] as char);
    }
    match rem {
        [a] => {
            let n = u32::from(*a) << 16;
            out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
            out.push('=');
            out.push('=');
        }
        [a, b] => {
            let n = (u32::from(*a) << 16) | (u32::from(*b) << 8);
            out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

/// Strips control characters and caps clipboard payloads at `MAX_CLIPBOARD_BYTES` on a UTF-8
/// boundary so untrusted process names/command lines can never inject escape sequences.
pub fn sanitize_clipboard(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_CLIPBOARD_BYTES));
    for ch in text.chars() {
        let safe = if ch.is_control() { ' ' } else { ch };
        if out.len() + safe.len_utf8() > MAX_CLIPBOARD_BYTES {
            break;
        }
        out.push(safe);
    }
    out.trim().to_string()
}

/// Builds an `OSC 52` write-only clipboard sequence (`ESC ] 52 ; c ; <base64> ST`), or `None` if
/// the sanitized text is empty.
pub fn osc52_sequence(text: &str) -> Option<String> {
    let clean = sanitize_clipboard(text);
    if clean.is_empty() {
        return None;
    }
    Some(format!(
        "\x1b]52;c;{}\x1b\\",
        encode_base64(clean.as_bytes())
    ))
}

/// Writes `text` to the system clipboard via `OSC 52` when stdout is a terminal.
/// Returns `true` if the sequence was written and flushed.
pub fn copy_to_clipboard(text: &str) -> bool {
    if !std::io::stdout().is_terminal() {
        return false;
    }
    let Some(seq) = osc52_sequence(text) else {
        return false;
    };
    let mut out = std::io::stdout().lock();
    out.write_all(seq.as_bytes()).is_ok() && out.flush().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taskbar_progress_sequences_and_clamping() {
        assert_eq!(
            taskbar_progress_seq(TaskbarProgress::Hidden),
            "\x1b]9;4;0;0\x1b\\"
        );
        assert_eq!(
            taskbar_progress_seq(TaskbarProgress::Normal(42)),
            "\x1b]9;4;1;42\x1b\\"
        );
        assert_eq!(
            taskbar_progress_seq(TaskbarProgress::Normal(250)),
            "\x1b]9;4;1;100\x1b\\"
        );
        assert_eq!(
            taskbar_progress_seq(TaskbarProgress::Error(100)),
            "\x1b]9;4;2;100\x1b\\"
        );
        assert_eq!(
            taskbar_progress_seq(TaskbarProgress::Indeterminate),
            "\x1b]9;4;3;0\x1b\\"
        );
        assert_eq!(
            terminal_bg_seq(Some((0xf8, 0xfa, 0xfc))),
            "\x1b]11;#f8fafc\x1b\\"
        );
        assert_eq!(terminal_bg_seq(None), "\x1b]111\x1b\\");
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foob"), "Zm9vYg==");
        assert_eq!(encode_base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn osc52_sanitizes_controls_and_caps_utf8_length() {
        assert_eq!(osc52_sequence("   \x1b\r\n\t  "), None);
        let seq = osc52_sequence("C:\\Program Files\\wintop\\wintop.exe\x1b[31m").unwrap();
        assert!(seq.starts_with("\x1b]52;c;"));
        assert!(seq.ends_with("\x1b\\"));
        assert!(!seq[7..seq.len() - 2].contains('\x1b'));

        let big = "é".repeat(3000); // 6000 UTF-8 bytes
        let clean = sanitize_clipboard(&big);
        assert!(clean.len() <= MAX_CLIPBOARD_BYTES);
        assert!(clean.chars().all(|c| c == 'é'));
    }
}
