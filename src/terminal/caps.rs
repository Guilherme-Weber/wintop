//! Terminal capability probing on interactive TUI startup.
//!
//! Sends a single batched VT query (`DECRQM ?2026`, Kitty keyboard `CSI ? u`, `OSC 11` background
//! color, `CSI 16 t` cell size in pixels, and `DA1` `CSI c` as a sentinel) before entering the
//! alternate screen, reads until the `DA1` reply arrives (or a short timeout expires), and parses
//! the capabilities without panicking on arbitrary bytes.

use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Console::{
    CONSOLE_MODE, ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
    GetConsoleMode, GetNumberOfConsoleInputEvents, GetStdHandle, INPUT_RECORD, KEY_EVENT,
    ReadConsoleInputW, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode,
};
use windows::Win32::System::Threading::WaitForSingleObject;

/// Maximum time spent waiting for terminal capability replies on startup.
const PROBE_TIMEOUT: Duration = Duration::from_millis(80);
/// Hard cap on raw response bytes collected during startup probing.
const MAX_REPLY_BYTES: usize = 512;

/// Batched VT query sequence. `DA1` (`\x1b[c`) is always last so we stop reading immediately once
/// the terminal answers it instead of waiting for `PROBE_TIMEOUT`.
pub const PROBE_QUERY: &[u8] = concat!(
    "\x1b[?2026$p",
    "\x1b[?u",
    "\x1b]11;?\x1b\\",
    "\x1b[16t",
    "\x1b[c",
)
.as_bytes();

/// Cell dimensions in pixels reported by `CSI 16 t` (`CSI 6 ; height ; width t`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellPx {
    pub width: u16,
    pub height: u16,
}

/// Capabilities advertised by the hosting terminal on TUI startup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TerminalCaps {
    /// DEC mode 2026 (`BeginSynchronizedUpdate` / `EndSynchronizedUpdate`) supported (`1 | 2 | 3`).
    pub sync_update: bool,
    /// Kitty keyboard protocol query (`CSI ? u`) received a valid `CSI ? <flags> u` reply.
    pub kitty_keyboard: bool,
    /// Primary Device Attributes (`DA1`) advertises Sixel graphics (`4`).
    pub sixel: bool,
    /// Primary Device Attributes (`DA1`) advertises clipboard (`OSC 52`, attribute `52`).
    pub osc52: bool,
    /// Terminal cell dimensions in pixels (`CSI 16 t`).
    pub cell_px: Option<CellPx>,
    /// Terminal background sRGB color (`OSC 11 ; rgb:rrrr/gggg/bbbb ST`).
    pub bg_rgb: Option<(u8, u8, u8)>,
}

impl TerminalCaps {
    /// Returns `Some(true)` when the detected terminal background is light (relative luminance
    /// above 50%), `Some(false)` when dark, or `None` when `OSC 11` was not answered.
    pub fn bg_is_light(&self) -> Option<bool> {
        let (r, g, b) = self.bg_rgb?;
        let luma = 0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b);
        Some(luma > 127.5)
    }

    /// Compact single-line summary for debug logs.
    pub fn summary(&self) -> String {
        let cell = match self.cell_px {
            Some(c) => format!("{}x{}px", c.width, c.height),
            None => "none".into(),
        };
        let bg = match self.bg_rgb {
            Some((r, g, b)) => format!("#{r:02x}{g:02x}{b:02x}"),
            None => "none".into(),
        };
        format!(
            "sync2026={} kitty={} sixel={} osc52={} cell={cell} bg={bg}",
            self.sync_update, self.kitty_keyboard, self.sixel, self.osc52
        )
    }
}

struct ConsoleModeGuard {
    hin: HANDLE,
    hout: HANDLE,
    orig_in: CONSOLE_MODE,
    orig_out: CONSOLE_MODE,
}

impl Drop for ConsoleModeGuard {
    fn drop(&mut self) {
        // SAFETY: `hin`/`hout` are the process console standard handles whose original modes were
        // captured by `GetConsoleMode`.
        unsafe {
            let _ = SetConsoleMode(self.hin, self.orig_in);
            let _ = SetConsoleMode(self.hout, self.orig_out);
        }
    }
}

/// Probes the current interactive terminal once for VT capabilities.
///
/// Returns `TerminalCaps::default()` when stdin/stdout is not a console TTY or when the terminal
/// does not answer within `PROBE_TIMEOUT`. Restores the original console input/output modes before
/// returning (including on unwind).
pub fn probe() -> TerminalCaps {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return TerminalCaps::default();
    }

    // SAFETY: `GetStdHandle` and `GetConsoleMode` operate on the standard console handles.
    let (hin, hout, orig_in, orig_out) = unsafe {
        let Ok(hin) = GetStdHandle(STD_INPUT_HANDLE) else {
            return TerminalCaps::default();
        };
        let Ok(hout) = GetStdHandle(STD_OUTPUT_HANDLE) else {
            return TerminalCaps::default();
        };
        let mut orig_in = CONSOLE_MODE(0);
        let mut orig_out = CONSOLE_MODE(0);
        if GetConsoleMode(hin, &raw mut orig_in).is_err()
            || GetConsoleMode(hout, &raw mut orig_out).is_err()
        {
            return TerminalCaps::default();
        }
        (hin, hout, orig_in, orig_out)
    };

    let _guard = ConsoleModeGuard {
        hin,
        hout,
        orig_in,
        orig_out,
    };

    // SAFETY: standard console handles; `_guard` restores both modes on drop.
    unsafe {
        if SetConsoleMode(hout, orig_out | ENABLE_VIRTUAL_TERMINAL_PROCESSING).is_err() {
            return TerminalCaps::default();
        }
        if SetConsoleMode(hin, ENABLE_VIRTUAL_TERMINAL_INPUT).is_err() {
            return TerminalCaps::default();
        }
    }

    {
        let mut out = std::io::stdout().lock();
        if out.write_all(PROBE_QUERY).is_err() || out.flush().is_err() {
            return TerminalCaps::default();
        }
    }

    let mut raw = Vec::with_capacity(256);
    let mut records = [INPUT_RECORD::default(); 64];
    let deadline = Instant::now() + PROBE_TIMEOUT;

    while raw.len() < MAX_REPLY_BYTES && !has_da1_reply(&raw) {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        let wait_ms = rem.as_millis().clamp(1, u128::from(u32::MAX)) as u32;
        // SAFETY: `hin` is the standard console input handle.
        let wait = unsafe { WaitForSingleObject(hin, wait_ms) };
        if wait != WAIT_OBJECT_0 {
            break;
        }

        let mut avail = 0u32;
        // SAFETY: `hin` is valid and `avail` is a local `u32`.
        if unsafe { GetNumberOfConsoleInputEvents(hin, &raw mut avail) }.is_err() || avail == 0 {
            continue;
        }

        let want = (avail as usize).min(records.len());
        let mut read = 0u32;
        // SAFETY: `records[..want]` is valid and initialized for `ReadConsoleInputW`.
        if unsafe { ReadConsoleInputW(hin, &mut records[..want], &raw mut read) }.is_err() {
            break;
        }

        for rec in &records[..(read as usize).min(want)] {
            if u32::from(rec.EventType) == KEY_EVENT {
                // SAFETY: `EventType == KEY_EVENT` selects the `KeyEvent` union field.
                let ke = unsafe { rec.Event.KeyEvent };
                if ke.bKeyDown.as_bool() {
                    // SAFETY: `ReadConsoleInputW` populates `UnicodeChar`.
                    let ch = unsafe { ke.uChar.UnicodeChar };
                    if ch != 0 && ch <= 0x7F && raw.len() < MAX_REPLY_BYTES {
                        raw.push(ch as u8);
                    }
                }
            }
        }
    }

    parse(&raw)
}

/// Returns `true` when `raw` contains a complete Primary Device Attributes (`DA1`) response
/// (`ESC [ ? <params> c` without `$`).
pub fn has_da1_reply(raw: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 < raw.len() {
        if raw[i] == 0x1B && raw[i + 1] == b'[' && raw[i + 2] == b'?' {
            let start = i + 3;
            let end = (start + 64).min(raw.len());
            let mut j = start;
            while j < end {
                let b = raw[j];
                if (0x40..=0x7E).contains(&b) {
                    if b == b'c' && !raw[start..j].contains(&b'$') {
                        return true;
                    }
                    break;
                }
                j += 1;
            }
        }
        i += 1;
    }
    false
}

/// Parses batched VT capability replies (`DECRQM`, Kitty keyboard, `OSC 11`, `CSI 16 t`, `DA1`).
///
/// Never panics on arbitrary or truncated bytes; unrecognized or malformed sequences are ignored.
pub fn parse(raw: &[u8]) -> TerminalCaps {
    let mut caps = TerminalCaps::default();
    let mut i = 0;

    while i + 1 < raw.len() {
        if raw[i] != 0x1B {
            i += 1;
            continue;
        }
        match raw[i + 1] {
            b'[' => {
                // CSI sequence: ESC [ <params/intermediates> <final 0x40..=0x7E>
                let start = i + 2;
                let limit = (start + 64).min(raw.len());
                let mut j = start;
                while j < limit && !(0x40..=0x7E).contains(&raw[j]) {
                    j += 1;
                }
                if j < limit {
                    parse_csi(&raw[start..j], raw[j], &mut caps);
                    i = j + 1;
                } else {
                    i += 2;
                }
            }
            b']' => {
                // OSC sequence: ESC ] <payload> (BEL | ESC \)
                let start = i + 2;
                let limit = (start + 128).min(raw.len());
                let mut j = start;
                let mut next = None;
                while j < limit {
                    if raw[j] == 0x07 {
                        next = Some((j, j + 1));
                        break;
                    }
                    if raw[j] == 0x1B && j + 1 < raw.len() && raw[j + 1] == b'\\' {
                        next = Some((j, j + 2));
                        break;
                    }
                    j += 1;
                }
                if let Some((end, after)) = next {
                    parse_osc(&raw[start..end], &mut caps);
                    i = after;
                } else {
                    i += 2;
                }
            }
            _ => i += 2,
        }
    }

    caps
}

fn parse_csi(body: &[u8], final_byte: u8, caps: &mut TerminalCaps) {
    match final_byte {
        b'y' => {
            // DECRPM: ?<mode>;<pm>$y
            let Some(rest) = body.strip_prefix(b"?") else {
                return;
            };
            let Some(rest) = rest.strip_suffix(b"$") else {
                return;
            };
            let Some(sep) = rest.iter().position(|&b| b == b';') else {
                return;
            };
            let mode = parse_u16(&rest[..sep]);
            let status = parse_u16(&rest[sep + 1..]);
            if mode == Some(2026) && matches!(status, Some(1..=3)) {
                caps.sync_update = true;
            }
        }
        b'u' => {
            // Kitty keyboard query response: ?<flags>u
            if let Some(rest) = body.strip_prefix(b"?")
                && parse_u16(rest).is_some()
            {
                caps.kitty_keyboard = true;
            }
        }
        b't' => {
            // XTWINOPS cell size in pixels: 6;<height>;<width>t
            let mut parts = body.split(|&b| b == b';');
            let op = parts.next().and_then(parse_u16);
            let h = parts.next().and_then(parse_u16);
            let w = parts.next().and_then(parse_u16);
            if parts.next().is_none()
                && op == Some(6)
                && let (Some(width), Some(height)) = (w, h)
                && (1..=512).contains(&width)
                && (1..=512).contains(&height)
            {
                caps.cell_px = Some(CellPx { width, height });
            }
        }
        b'c' => {
            // DA1: ?<class>;<attr1>;<attr2>...c
            let Some(rest) = body.strip_prefix(b"?") else {
                return;
            };
            if rest.contains(&b'$') {
                return;
            }
            let mut parts = rest.split(|&b| b == b';');
            // Skip conformance level/class (e.g. 61, 62, 65).
            if parts.next().and_then(parse_u16).is_none() {
                return;
            }
            for p in parts {
                match parse_u16(p) {
                    Some(4) => caps.sixel = true,
                    Some(52) => caps.osc52 = true,
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn parse_osc(body: &[u8], caps: &mut TerminalCaps) {
    let Some(rest) = body.strip_prefix(b"11;rgb:") else {
        return;
    };
    let mut parts = rest.split(|&b| b == b'/');
    let r = parts.next().and_then(parse_xcolor_channel);
    let g = parts.next().and_then(parse_xcolor_channel);
    let b = parts.next().and_then(parse_xcolor_channel);
    if parts.next().is_none()
        && let (Some(r), Some(g), Some(b)) = (r, g, b)
    {
        caps.bg_rgb = Some((r, g, b));
    }
}

fn parse_u16(bytes: &[u8]) -> Option<u16> {
    if bytes.is_empty() || bytes.len() > 5 {
        return None;
    }
    let mut v = 0u32;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v * 10 + u32::from(b - b'0');
    }
    u16::try_from(v).ok()
}

/// Parses an XParseColor hex channel (`1..=4` hex digits) normalized to 8-bit sRGB.
fn parse_xcolor_channel(bytes: &[u8]) -> Option<u8> {
    if bytes.is_empty() || bytes.len() > 4 {
        return None;
    }
    let mut v = 0u32;
    for &b in bytes {
        let d = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return None,
        };
        v = (v << 4) | u32::from(d);
    }
    let scaled = match bytes.len() {
        1 => v * 0x11,
        2 => v,
        3 => v >> 4,
        4 => v >> 8,
        _ => return None,
    };
    u8::try_from(scaled).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WT_REAL_REPLY: &[u8] = concat!(
        "\x1b[?2026;2$y",
        "\x1b[?0u",
        "\x1b]11;rgb:0c0c/0c0c/0c0c\x1b\\",
        "\x1b[6;20;10t",
        "\x1b[?61;4;6;7;14;21;22;23;24;28;32;42;52c",
    )
    .as_bytes();

    const CONHOST_REAL_REPLY: &[u8] =
        concat!("\x1b[?2026;0$y", "\x1b[?61;1;6;7;21;22;23;24;28;32;42;52c",).as_bytes();

    #[test]
    fn parses_real_windows_terminal_1_25_reply() {
        assert!(has_da1_reply(WT_REAL_REPLY));
        let caps = parse(WT_REAL_REPLY);
        assert_eq!(
            caps,
            TerminalCaps {
                sync_update: true,
                kitty_keyboard: true,
                sixel: true,
                osc52: true,
                cell_px: Some(CellPx {
                    width: 10,
                    height: 20,
                }),
                bg_rgb: Some((0x0c, 0x0c, 0x0c)),
            }
        );
        assert_eq!(caps.bg_is_light(), Some(false));
        assert!(caps.summary().contains("sync2026=true"));
        assert!(caps.summary().contains("cell=10x20px"));
        assert!(caps.summary().contains("bg=#0c0c0c"));
    }

    #[test]
    fn parses_real_conhost_reply() {
        assert!(has_da1_reply(CONHOST_REAL_REPLY));
        let caps = parse(CONHOST_REAL_REPLY);
        assert_eq!(
            caps,
            TerminalCaps {
                sync_update: false,
                kitty_keyboard: false,
                sixel: false,
                osc52: true,
                cell_px: None,
                bg_rgb: None,
            }
        );
        assert_eq!(caps.bg_is_light(), None);
    }

    #[test]
    fn parses_osc11_with_bel_and_light_background() {
        let reply = b"\x1b]11;rgb:ffff/f8f8/e0e0\x07\x1b[?2026;3$y";
        assert!(!has_da1_reply(reply));
        let caps = parse(reply);
        assert!(caps.sync_update);
        assert_eq!(caps.bg_rgb, Some((0xff, 0xf8, 0xe0)));
        assert_eq!(caps.bg_is_light(), Some(true));
    }

    #[test]
    fn rejects_invalid_or_out_of_range_fields() {
        // Mode 2026 permanently reset (4) is not usable; cell size 0 or >512 rejected.
        let reply = b"\x1b[?2026;4$y\x1b[6;0;10t\x1b[6;20;999t\x1b]11;rgb:zzzz/00/00\x1b\\";
        let caps = parse(reply);
        assert_eq!(caps, TerminalCaps::default());
    }

    #[test]
    fn fuzz_terminal_caps() {
        let seeds: Vec<Vec<u8>> = vec![
            WT_REAL_REPLY.to_vec(),
            CONHOST_REAL_REPLY.to_vec(),
            b"\x1b]11;rgb:f/00/abc/ffff\x07".to_vec(),
            b"\x1b[?2026;1$y\x1b[?1u\x1b[6;16;8t\x1b[?65;4c".to_vec(),
        ];
        crate::fuzz::run("terminal_caps", &seeds, MAX_REPLY_BYTES, |_rng, data| {
            let _ = has_da1_reply(data);
            let caps = parse(data);
            if let Some(cell) = caps.cell_px {
                assert!((1..=512).contains(&cell.width));
                assert!((1..=512).contains(&cell.height));
            }
            let _ = caps.bg_is_light();
        });
    }
}
