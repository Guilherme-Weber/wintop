//! Hardened portable Windows Terminal configuration and host-window controls (ADR 0009).
//!
//! `wintop` runs elevated and ships a trimmed portable copy of Windows Terminal under `terminal\`.
//! This module is the single source of truth for:
//! - the pinned Windows Terminal version, ZIP SHA-256, and minimal file allowlist (excluding
//!   `Microsoft.Terminal.Settings.Editor.dll`, `elevate-shim.exe`, `WindowsTerminalShellExt.dll`,
//!   and `wt.exe`);
//! - generating the locked-down `terminal\settings\settings.json` (no tabs, no URL auto-detection,
//!   no right-click menu, no dynamic profiles, and every escape-capable keybinding unbound);
//! - runtime hardening of the parent `WindowsTerminal.exe` window (`DeleteMenu` on `0x1000`
//!   `Settings` in the title-bar system menu and `ShowWindowAsync(SW_MAXIMIZE)` for
//!   `start_maximized`).

pub mod caps;
pub mod vt;

use std::path::{Path, PathBuf};

use windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, PROPERTYKEY, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromPoint, MonitorFromRect,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::{ExtractIconExW, SHStrDupW};
use windows::Win32::UI::WindowsAndMessaging::{
    DeleteMenu, DestroyIcon, EnumWindows, GetClassNameW, GetSystemMenu, GetWindowPlacement,
    GetWindowThreadProcessId, HICON, ICON_BIG, ICON_SMALL, IsIconic, IsWindowVisible, MF_BYCOMMAND,
    SW_MAXIMIZE, SW_RESTORE, SW_SHOWMINIMIZED, SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW,
    SetForegroundWindow, SetWindowPos, ShowWindowAsync, WINDOWPLACEMENT, WM_SETICON,
};
use windows::core::{BOOL, GUID, PCWSTR};

/// Pinned official `microsoft/terminal` portable release version.
pub const WT_VERSION: &str = "1.25.3131.0";
/// Expected SHA-256 (lowercase hex) of `Microsoft.WindowsTerminal_<WT_VERSION>_x64.zip`.
pub const WT_ZIP_SHA256: &str = "273d6f1502eca1b5bd95c43f5d4d7ec72cc503df340102f8659717e5bead3437";
/// Subfolder next to `wintop.exe` holding the portable Windows Terminal.
pub const TERMINAL_DIR: &str = "terminal";
/// Host executable inside `terminal\`.
pub const TERMINAL_EXE: &str = "WindowsTerminal.exe";
/// Marker file that switches Windows Terminal into portable mode.
pub const PORTABLE_MARKER: &str = ".portable";
/// Version stamp written by packaging/installation to skip redundant DLL swaps when unchanged.
pub const VERSION_FILE: &str = "VERSION";
/// Fixed GUID for the sole visible profile in the portable `settings.json`.
pub const WT_PROFILE_GUID: &str = "{5a8d2c60-9a91-4d8e-9b7a-7c0000000001}";

/// Custom `WM_SYSCOMMAND` ID appended by Windows Terminal 1.25 to the window system menu
/// (`Settings`). Removing it from `GetSystemMenu` closes the right-click title-bar escape path.
const SC_WT_SETTINGS: u32 = 0x1000;

/// Taskbar identity (AppUserModelID) shared by the Start menu shortcut and the portable Windows
/// Terminal window. Without it the taskbar knows the window only as the bare
/// `WindowsTerminal.exe`: pinning it then starts the terminal unelevated, which cannot launch the
/// `requireAdministrator` wintop.exe (0x800702E4), and a pinned shortcut never groups with the
/// running window.
pub const APP_USER_MODEL_ID: &str = "wintop.Monitor";

/// `System.AppUserModel.*` property keys (`propkey.h`), by property id.
const fn app_user_model_key(pid: u32) -> PROPERTYKEY {
    PROPERTYKEY {
        fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid,
    }
}
pub const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = app_user_model_key(5);
const PKEY_RELAUNCH_COMMAND: PROPERTYKEY = app_user_model_key(2);
const PKEY_RELAUNCH_ICON: PROPERTYKEY = app_user_model_key(3);
const PKEY_RELAUNCH_NAME: PROPERTYKEY = app_user_model_key(4);

/// Per-monitor DPI awareness for the current thread while alive: window rectangles in physical
/// pixels, the same on every monitor. Without it (wintop is a DPI-unaware console app) Windows
/// scales them by the monitor's DPI and a saved size shrank on every start (measured: 800x480
/// came back as 640x384 at 125%).
struct PhysicalPixels(DPI_AWARENESS_CONTEXT);

impl PhysicalPixels {
    fn enter() -> Self {
        // SAFETY: plain thread-state change, undone in `drop`.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: restores the context `enter` replaced.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

/// Top-left of the primary monitor's work area relative to its origin (workspace offset).
fn primary_work_origin() -> (i32, i32) {
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain value query; `mi` is a valid out structure with its size set.
    let ok = unsafe {
        let m = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        GetMonitorInfoW(m, &raw mut mi).as_bool()
    };
    if ok {
        (
            mi.rcWork.left - mi.rcMonitor.left,
            mi.rcWork.top - mi.rcMonitor.top,
        )
    } else {
        (0, 0)
    }
}

/// Sets a string property (`VT_LPWSTR`) on a shell property store.
pub fn set_string_property(
    store: &IPropertyStore,
    key: &PROPERTYKEY,
    value: &str,
) -> windows::core::Result<()> {
    let wide = crate::win::wide(value);
    // SAFETY: the string is duplicated into COM memory (`SHStrDupW`), owned by `var` and freed
    // by `PropVariantClear` after `SetValue` (which copies it), as `InitPropVariantFromString`
    // does.
    unsafe {
        let mut var = PROPVARIANT::default();
        let inner = &mut *var.Anonymous.Anonymous;
        inner.vt = VT_LPWSTR;
        inner.Anonymous.pwszVal = SHStrDupW(PCWSTR(wide.as_ptr()))?;
        let r = store.SetValue(key, &raw const var);
        let _ = PropVariantClear(&raw mut var);
        r
    }
}
/// Top-level window class of `WindowsTerminal.exe`.
const WT_WINDOW_CLASS: &str = "CASCADIA_HOSTING_WINDOW_CLASS";

/// Minimal allowlist of files copied from the official Microsoft Windows Terminal ZIP.
///
/// Explicitly omits `Microsoft.Terminal.Settings.Editor.dll` (fail-closed if Settings UI is ever
/// triggered), `Microsoft.Terminal.UI.Markdown.dll`, `elevate-shim.exe`,
/// `WindowsTerminalShellExt.dll`, `wt.exe`, `CascadiaCode*.ttf`, and profile icon folders.
pub const WT_ZIP_ALLOWLIST: &[&str] = &[
    "CascadiaMono.ttf",
    "CascadiaMonoItalic.ttf",
    "Microsoft.Terminal.Control.dll",
    "Microsoft.Terminal.Settings.Model.dll",
    "Microsoft.Terminal.UI.dll",
    "Microsoft.UI.Xaml.dll",
    "Microsoft.UI.Xaml/Assets/NoiseAsset_256x256_PNG.png",
    "NOTICE.html",
    "OpenConsole.exe",
    "OpenConsoleProxy.dll",
    "TerminalApp.dll",
    "TerminalConnection.dll",
    "TerminalThemeHelpers.dll",
    "WindowsTerminal.exe",
    "defaults.json",
    "resources.pri",
];

/// Generated metadata/config files placed inside `terminal\` alongside `WT_ZIP_ALLOWLIST`.
pub const WT_GENERATED_FILES: &[&str] = &[PORTABLE_MARKER, VERSION_FILE, "settings/settings.json"];

/// Built-in `defaults.json` keybindings that open tabs, windows, panes, command palette, settings,
/// profile dropdowns, Quake mode, suggestions, or menus — all explicitly unbound (`"id": null`).
pub const DISABLED_KEYS: &[&str] = &[
    "ctrl+,",
    "ctrl+shift+,",
    "ctrl+alt+,",
    "ctrl+shift+p",
    "ctrl+shift+f",
    "ctrl+shift+space",
    "ctrl+shift+period",
    "win+sc(41)",
    "alt+space",
    "menu",
    "ctrl+shift+t",
    "ctrl+shift+n",
    "ctrl+shift+d",
    "ctrl+shift+w",
    "ctrl+shift+1",
    "ctrl+shift+2",
    "ctrl+shift+3",
    "ctrl+shift+4",
    "ctrl+shift+5",
    "ctrl+shift+6",
    "ctrl+shift+7",
    "ctrl+shift+8",
    "ctrl+shift+9",
    "ctrl+tab",
    "ctrl+shift+tab",
    "ctrl+alt+1",
    "ctrl+alt+2",
    "ctrl+alt+3",
    "ctrl+alt+4",
    "ctrl+alt+5",
    "ctrl+alt+6",
    "ctrl+alt+7",
    "ctrl+alt+8",
    "ctrl+alt+9",
    "alt+shift+-",
    "alt+shift+plus",
    "alt+shift+up",
    "alt+shift+down",
    "alt+shift+left",
    "alt+shift+right",
    "alt+up",
    "alt+down",
    "alt+left",
    "alt+right",
    "ctrl+alt+left",
];

/// Built-in dynamic profile generators disabled in the portable `settings.json`.
const DISABLED_PROFILE_SOURCES: &[&str] = &[
    "Windows.Terminal.Wsl",
    "Windows.Terminal.Azure",
    "Windows.Terminal.PowershellCore",
    "Windows.Terminal.SSH",
    "Windows.Terminal.VisualStudio",
];

/// Built-in default profile GUIDs (Windows PowerShell and Command Prompt), hidden explicitly.
const HIDDEN_BUILTIN_PROFILES: &[&str] = &[
    "{61c54bbd-c2c6-5271-96e7-009a87ff44bf}",
    "{0caa0dad-35be-5f56-a8ff-afceeeaa6101}",
];

/// Returns whether a forward-slash relative path inside `terminal\` belongs to the closed
/// allowlist (neither path traversal nor disallowed binaries like `Settings.Editor.dll`).
pub fn is_allowed_rel_path(rel: &str) -> bool {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.contains('\\')
        || rel.contains(':')
        || rel
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return false;
    }
    WT_ZIP_ALLOWLIST.contains(&rel) || WT_GENERATED_FILES.contains(&rel)
}

/// Escapes a string for embedding inside a JSON string literal (RFC 8259).
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Generates the hardened `terminal\settings\settings.json`.
///
/// Every wintop launch (the scheduled task, the conhost relaunch) passes `wintop.exe` explicitly
/// on the command line, so `defaultProfile` only runs when the terminal is started bare: an old
/// taskbar pin of `WindowsTerminal.exe`, or a double-click on it. That terminal is not elevated
/// and cannot start the `requireAdministrator` exe (0x800702E4), so `profile_cmd` is a launcher
/// that elevates it instead (`install::bare_terminal_command`). This file also locks down every
/// UI and keybinding surface.
pub fn settings_json(profile_cmd: &str) -> String {
    let cmd = json_escape(profile_cmd);
    let sources = DISABLED_PROFILE_SOURCES
        .iter()
        .map(|s| format!("    \"{s}\""))
        .collect::<Vec<_>>()
        .join(",\n");
    let hidden_profiles = HIDDEN_BUILTIN_PROFILES
        .iter()
        .map(|g| format!("      {{ \"guid\": \"{g}\", \"hidden\": true }}"))
        .collect::<Vec<_>>()
        .join(",\n");
    let keys = DISABLED_KEYS
        .iter()
        .map(|k| format!("    {{ \"keys\": \"{}\", \"id\": null }}", json_escape(k)))
        .collect::<Vec<_>>()
        .join(",\n");

    format!(
        r#"{{
  "$schema": "https://aka.ms/terminal-profiles-schema",
  "defaultProfile": "{WT_PROFILE_GUID}",
  "showTabsInTitlebar": false,
  "alwaysShowTabs": false,
  "showTabsFullscreen": false,
  "showTerminalTitleInTitlebar": true,
  "disableAnimations": true,
  "warning.confirmCloseAllTabs": false,
  "experimental.detectURLs": false,
  "experimental.rightClickContextMenu": false,
  "launchMode": "default",
  "initialCols": 120,
  "initialRows": 30,
  "newTabMenu": [],
  "disabledProfileSources": [
{sources}
  ],
  "profiles": {{
    "defaults": {{
      "hidden": true,
      "historySize": 0,
      "closeOnExit": "always",
      "font": {{
        "face": "Cascadia Mono",
        "size": 10
      }},
      "padding": "0",
      "suppressApplicationTitle": true
    }},
    "list": [
      {{
        "guid": "{WT_PROFILE_GUID}",
        "name": "wintop",
        "commandline": "{cmd}",
        "hidden": false
      }},
{hidden_profiles}
    ]
  }},
  "actions": [],
  "keybindings": [
{keys}
  ]
}}
"#
    )
}

/// Argument list passed to `terminal\WindowsTerminal.exe` to host `wintop_exe` in an isolated
/// window with explicit title and command line.
pub fn launch_args(wintop_exe: &Path) -> Vec<String> {
    vec![
        "-w".into(),
        "new".into(),
        "--title".into(),
        "wintop".into(),
        "--suppressApplicationTitle".into(),
        "--".into(),
        wintop_exe.to_string_lossy().into_owned(),
    ]
}

/// Single command-line argument string for Task Scheduler `<Exec><Arguments>`.
pub fn task_arguments(wintop_exe: &Path) -> String {
    let exe = wintop_exe.to_string_lossy().replace('"', "");
    format!("-w new --title wintop --suppressApplicationTitle -- \"{exe}\"")
}

/// Handle to the verified portable `WindowsTerminal.exe` host window running this `wintop` copy.
#[derive(Clone, Copy, Debug)]
pub struct HostWindow {
    pub pid: u32,
    hwnd: isize,
}

impl HostWindow {
    /// Removes the `Settings` (`0x1000`) entry from the title-bar system menu so right-clicking
    /// the window bar cannot trigger the settings UI on an elevated window.
    pub fn harden(&self) -> bool {
        let hwnd = HWND(std::ptr::without_provenance_mut(self.hwnd as usize));
        // SAFETY: `hwnd` was enumerated from `EnumWindows` for our verified parent PID; invalid
        // handles simply return a null HMENU and `DeleteMenu` returns FALSE.
        unsafe {
            let menu = GetSystemMenu(hwnd, false);
            if menu.is_invalid() {
                return false;
            }
            DeleteMenu(menu, SC_WT_SETTINGS, MF_BYCOMMAND).is_ok()
        }
    }

    /// Gives the window wintop's taskbar identity: it groups with the pinned Start menu shortcut,
    /// and pinning the running window stores `relaunch` (the `wintop` task, or the exe itself for
    /// a portable copy) with wintop's name and icon instead of the bare terminal.
    pub fn set_taskbar_identity(&self, relaunch: &str, icon: &str) -> bool {
        let hwnd = HWND(std::ptr::without_provenance_mut(self.hwnd as usize));
        let set = || -> windows::core::Result<()> {
            // SAFETY: `hwnd` is our verified parent WT window; the store is released on drop.
            let store: IPropertyStore = unsafe { SHGetPropertyStoreForWindow(hwnd)? };
            // The ID first: the shell keeps a RelaunchCommand only on a window that already has
            // one (set before it, the command was dropped while the name and icon stayed).
            set_string_property(&store, &PKEY_APP_USER_MODEL_ID, APP_USER_MODEL_ID)?;
            set_string_property(&store, &PKEY_RELAUNCH_COMMAND, relaunch)?;
            set_string_property(&store, &PKEY_RELAUNCH_NAME, "wintop")?;
            set_string_property(&store, &PKEY_RELAUNCH_ICON, icon)
        };
        set().is_ok()
    }

    /// The window is minimized (the UI skips drawing until it is restored).
    pub fn is_minimized(&self) -> bool {
        let hwnd = HWND(std::ptr::without_provenance_mut(self.hwnd as usize));
        // SAFETY: no preconditions; a stale handle returns FALSE.
        unsafe { IsIconic(hwnd) }.as_bool()
    }

    /// Restored-window rectangle (left, top, right, bottom) while the window is not minimized.
    pub fn placement(&self) -> Option<[i32; 4]> {
        let hwnd = HWND(std::ptr::without_provenance_mut(self.hwnd as usize));
        let mut wp = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        let _dpi = PhysicalPixels::enter();
        // SAFETY: `wp` is a valid out structure with its `length` set.
        unsafe { GetWindowPlacement(hwnd, &raw mut wp) }.ok()?;
        if wp.showCmd == SW_SHOWMINIMIZED.0 as u32 {
            return None;
        }
        let r = wp.rcNormalPosition;
        Some([r.left, r.top, r.right, r.bottom])
    }

    /// Moves the window to `rect` (a remembered placement, workspace coordinates as
    /// `placement` gives them). A rectangle on no current monitor (one was unplugged) is refused.
    /// `SetWindowPos`, not `SetWindowPlacement`: Windows Terminal ignores the latter (checked
    /// live: it returned success and the window stayed put).
    pub fn place(&self, rect: [i32; 4]) -> bool {
        let _dpi = PhysicalPixels::enter();
        // Workspace coordinates are offset by the primary monitor's work area (a taskbar on the
        // top or left edge); screen coordinates are what `SetWindowPos` takes.
        let (dx, dy) = primary_work_origin();
        let [left, top, right, bottom] = rect;
        let rc = RECT {
            left: left + dx,
            top: top + dy,
            right: right + dx,
            bottom: bottom + dy,
        };
        // SAFETY: plain value query.
        if unsafe { MonitorFromRect(&raw const rc, MONITOR_DEFAULTTONULL) }.is_invalid() {
            return false;
        }
        let hwnd = HWND(std::ptr::without_provenance_mut(self.hwnd as usize));
        // Twice: a move onto a monitor with another DPI makes Windows Terminal rescale itself
        // (`WM_DPICHANGED`, measured 0.8x from 125% to 100%), so the second call, on the
        // target monitor already, sets the exact size.
        (0..2).all(|_| {
            // SAFETY: `hwnd` is our verified parent WT window; plain values.
            unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    rc.left,
                    rc.top,
                    rc.right - rc.left,
                    rc.bottom - rc.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            }
            .is_ok()
        })
    }

    /// Maximizes the portable Windows Terminal host window (`start_maximized = true`).
    pub fn maximize(&self) -> bool {
        let hwnd = HWND(std::ptr::without_provenance_mut(self.hwnd as usize));
        // SAFETY: `ShowWindowAsync` posts a show-state command asynchronously without blocking.
        unsafe { ShowWindowAsync(hwnd, SW_MAXIMIZE).as_bool() }
    }

    /// Applies `wintop.exe`'s embedded application icon to the portable Windows Terminal title
    /// bar and taskbar button, returning an RAII guard that restores the previous icons and
    /// destroys the extracted `HICON` handles on drop.
    pub fn apply_app_icon(&self) -> Option<HostIconGuard> {
        let exe = std::env::current_exe().ok()?;
        let exe_w = crate::win::wide_os(exe.as_os_str());
        let mut large = HICON::default();
        let mut small = HICON::default();
        // SAFETY: `exe_w` is NUL-terminated; `large` and `small` are valid local out pointers.
        let extracted = unsafe {
            ExtractIconExW(
                PCWSTR(exe_w.as_ptr()),
                0,
                Some(&raw mut large),
                Some(&raw mut small),
                1,
            )
        };
        if extracted == 0 || (large.is_invalid() && small.is_invalid()) {
            return None;
        }
        let hwnd = HWND(std::ptr::without_provenance_mut(self.hwnd as usize));
        // SAFETY: `hwnd` is our verified parent WT window; `WM_SETICON` takes `ICON_BIG`/`ICON_SMALL`
        // and an `HICON` handle (owned by `HostIconGuard` for the full UI lifetime).
        let (prev_large, prev_small) = unsafe {
            let pl = if large.is_invalid() {
                LRESULT(0)
            } else {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_BIG as usize)),
                    Some(LPARAM(large.0 as isize)),
                )
            };
            let ps = if small.is_invalid() {
                LRESULT(0)
            } else {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_SMALL as usize)),
                    Some(LPARAM(small.0 as isize)),
                )
            };
            (pl, ps)
        };
        Some(HostIconGuard {
            hwnd: self.hwnd,
            large,
            small,
            prev_large,
            prev_small,
        })
    }
}

/// Keeps the `HICON` handles applied to the portable Windows Terminal window alive until `ui::run`
/// exits, then restores the previous icons and frees the handles.
pub struct HostIconGuard {
    hwnd: isize,
    large: HICON,
    small: HICON,
    prev_large: LRESULT,
    prev_small: LRESULT,
}

impl Drop for HostIconGuard {
    fn drop(&mut self) {
        let hwnd = HWND(std::ptr::without_provenance_mut(self.hwnd as usize));
        // SAFETY: restore previous icons (best-effort if the window is already closing) before
        // destroying our extracted `HICON` handles.
        unsafe {
            if !self.large.is_invalid() {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_BIG as usize)),
                    Some(LPARAM(self.prev_large.0)),
                );
                let _ = DestroyIcon(self.large);
            }
            if !self.small.is_invalid() {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_SMALL as usize)),
                    Some(LPARAM(self.prev_small.0)),
                );
                let _ = DestroyIcon(self.small);
            }
        }
    }
}

/// Documented x64 layout of `PROCESS_BASIC_INFORMATION` (`ProcessBasicInformation` = class 0).
#[repr(C)]
#[derive(Default)]
struct ProcessBasicInfo {
    exit_status: isize,
    peb_base_address: usize,
    affinity_mask: usize,
    base_priority: isize,
    unique_process_id: usize,
    inherited_from_unique_process_id: usize,
}

const _: () = assert!(size_of::<ProcessBasicInfo>() == 48);

/// Parent PID of the current process via `NtQueryInformationProcess(ProcessBasicInformation)`
/// (no external handles opened).
pub fn parent_pid() -> Option<u32> {
    let mut info = ProcessBasicInfo::default();
    let mut ret_len = 0u32;
    // SAFETY: `GetCurrentProcess()` is a pseudo-handle; `info` is a local struct of exact size.
    let status = unsafe {
        NtQueryInformationProcess(
            GetCurrentProcess(),
            ProcessBasicInformation,
            (&raw mut info).cast(),
            size_of::<ProcessBasicInfo>() as u32,
            &raw mut ret_len,
        )
    };
    if status.is_err() {
        return None;
    }
    let pid = u32::try_from(info.inherited_from_unique_process_id).ok()?;
    (pid != 0).then_some(pid)
}

/// Returns the sibling `terminal\WindowsTerminal.exe` path for the current `wintop.exe`.
pub fn sibling_terminal_exe() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    let dir = me.parent()?;
    Some(dir.join(TERMINAL_DIR).join(TERMINAL_EXE))
}

fn canon_lower(p: &Path) -> String {
    std::fs::canonicalize(p).map_or_else(
        |_| p.to_string_lossy().to_ascii_lowercase(),
        |c| c.to_string_lossy().to_ascii_lowercase(),
    )
}

/// Finds the top-level `CASCADIA_HOSTING_WINDOW_CLASS` window belonging to `pid`.
fn find_wt_window(pid: u32) -> Option<isize> {
    struct Search {
        pid: u32,
        found: Option<isize>,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `Search` on the stack of `find_wt_window` for the duration of
        // `EnumWindows`.
        let search = unsafe { &mut *(lparam.0 as *mut Search) };
        let mut win_pid = 0u32;
        // SAFETY: `hwnd` is a window enumerated by `EnumWindows`; `win_pid` is a local `u32`.
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, Some(&raw mut win_pid));
        }
        if win_pid != search.pid {
            return BOOL(1);
        }
        // SAFETY: `hwnd` is valid for this callback.
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return BOOL(1);
        }
        let mut buf = [0u16; 64];
        // SAFETY: local buffer with length passed.
        let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
        let cls = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
        if cls == WT_WINDOW_CLASS {
            search.found = Some(hwnd.0 as isize);
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut search = Search { pid, found: None };
    // SAFETY: `callback` only accesses `search`, which stays alive for the synchronous call.
    let _ = unsafe { EnumWindows(Some(callback), LPARAM((&raw mut search) as isize)) };
    search.found
}

/// Verified PID of our own sibling portable `WindowsTerminal.exe` parent process (zero process
/// handles opened). Returns `None` when not hosted by our portable terminal.
pub fn portable_host_pid() -> Option<u32> {
    let expected = sibling_terminal_exe()?;
    if !expected.is_file() {
        return None;
    }
    let ppid = parent_pid()?;
    let parent_path = crate::collect::proc_path::dos_image_path(ppid)?;
    (canon_lower(&parent_path) == canon_lower(&expected)).then_some(ppid)
}

/// Detects whether this `wintop.exe` is hosted inside its own sibling portable
/// `terminal\WindowsTerminal.exe` and returns its top-level window handle.
///
/// Verification compares the kernel-reported image path of the parent PID (zero handles opened)
/// against `<exe_dir>\terminal\WindowsTerminal.exe`, so an unrelated installed Windows Terminal
/// window is never touched.
pub fn portable_host() -> Option<HostWindow> {
    let ppid = portable_host_pid()?;
    let hwnd = find_wt_window(ppid)?;
    Some(HostWindow { pid: ppid, hwnd })
}

/// Brings an already-running portable `wintop` window hosted by our sibling
/// `terminal\WindowsTerminal.exe` to the foreground when a second instance is launched.
///
/// Matches by kernel image path (`SystemProcessIdInformation`, zero process handles) and skips our
/// own parent PID, so unrelated Windows Terminal windows are never touched.
pub fn focus_existing_portable_window() -> bool {
    let Some(expected) = sibling_terminal_exe() else {
        return false;
    };
    if !expected.is_file() {
        return false;
    }
    let expected_canon = canon_lower(&expected);
    let own_parent = parent_pid();

    struct Search {
        expected_canon: String,
        own_parent: Option<u32>,
        found: Option<isize>,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to `Search` on the stack for the duration of `EnumWindows`.
        let search = unsafe { &mut *(lparam.0 as *mut Search) };
        // SAFETY: `hwnd` is a valid enumerated window.
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return BOOL(1);
        }
        let mut buf = [0u16; 64];
        // SAFETY: local buffer with length passed.
        let n = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
        let cls = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
        if cls != WT_WINDOW_CLASS {
            return BOOL(1);
        }
        let mut win_pid = 0u32;
        // SAFETY: `win_pid` is a local `u32`.
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, Some(&raw mut win_pid));
        }
        if win_pid == 0 || Some(win_pid) == search.own_parent {
            return BOOL(1);
        }
        let Some(path) = crate::collect::proc_path::dos_image_path(win_pid) else {
            return BOOL(1);
        };
        if canon_lower(&path) == search.expected_canon {
            search.found = Some(hwnd.0 as isize);
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut search = Search {
        expected_canon,
        own_parent,
        found: None,
    };
    // SAFETY: `callback` accesses `search` synchronously during `EnumWindows`.
    let _ = unsafe { EnumWindows(Some(callback), LPARAM((&raw mut search) as isize)) };
    let Some(raw_hwnd) = search.found else {
        return false;
    };
    let hwnd = HWND(std::ptr::without_provenance_mut(raw_hwnd as usize));
    // SAFETY: `hwnd` is the verified existing portable WT window.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
    true
}

/// Environment guard preventing an infinite relaunch loop if `WindowsTerminal.exe` ever falls back
/// to a classic console.
const RELAUNCH_ENV: &str = "WINTOP_RELAUNCHED";

/// Pure decision rule for whether an interactive TUI launch should hand off from `conhost` to
/// the sibling portable Windows Terminal (ADR 0009).
pub fn should_relaunch_in_portable(
    classic_console: bool,
    is_tty: bool,
    already_relaunched: bool,
    has_sibling_terminal: bool,
) -> bool {
    classic_console && is_tty && !already_relaunched && has_sibling_terminal
}

/// Returns whether the current interactive process is running in `conhost` with a sibling portable
/// `terminal\WindowsTerminal.exe` ready to host the TUI instead.
pub fn should_relaunch_here() -> bool {
    use std::io::IsTerminal;
    let is_tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let has_sibling = sibling_terminal_exe().is_some_and(|p| p.is_file());
    should_relaunch_in_portable(
        crate::win::is_classic_console(),
        is_tty,
        std::env::var_os(RELAUNCH_ENV).is_some(),
        has_sibling,
    )
}

/// Spawns our sibling `terminal\WindowsTerminal.exe` hosting the current `wintop.exe` and returns
/// `Ok(())` once the process is started (the caller exits so the temporary `conhost` window closes
/// immediately). When running in `Mode::Installed`, verifies the terminal binary's ACL chain first.
pub fn relaunch_in_portable(mode: &crate::install::Mode) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let term_exe = sibling_terminal_exe().ok_or("portable terminal path unavailable")?;
    if !term_exe.is_file() {
        return Err(format!("{} not found", term_exe.display()));
    }
    if matches!(mode, crate::install::Mode::Installed) {
        crate::install::trusted_file(&term_exe)?;
    }
    let dir = me.parent().ok_or("no executable folder")?;
    std::process::Command::new(&term_exe)
        .args(launch_args(&me))
        .current_dir(dir)
        .env(RELAUNCH_ENV, "1")
        .spawn()
        .map_err(|e| format!("{}: {e}", term_exe.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_json_escapes_path_and_disables_all_escape_vectors() {
        let json = settings_json(r#""C:\Windows\System32\schtasks.exe" /run /tn "wintop""#);

        // Command escaped properly for JSON.
        assert!(json.contains(
            r#""commandline": "\"C:\\Windows\\System32\\schtasks.exe\" /run /tn \"wintop\"""#
        ));
        // Tab bar, URL detection, context menu, animations, and close confirmation off.
        for required in [
            r#""showTabsInTitlebar": false"#,
            r#""alwaysShowTabs": false"#,
            r#""showTabsFullscreen": false"#,
            r#""experimental.detectURLs": false"#,
            r#""experimental.rightClickContextMenu": false"#,
            r#""warning.confirmCloseAllTabs": false"#,
            r#""newTabMenu": []"#,
            r#""hidden": true"#,
            r#""historySize": 0"#,
            r#""closeOnExit": "always""#,
            r#""suppressApplicationTitle": true"#,
        ] {
            assert!(json.contains(required), "missing {required} in:\n{json}");
        }
        // Built-in PowerShell and cmd profiles hidden.
        for guid in HIDDEN_BUILTIN_PROFILES {
            assert!(json.contains(guid), "missing hidden profile {guid}");
        }
        // Every escape-capable keybinding explicitly unbound.
        for key in DISABLED_KEYS {
            let entry = format!(r#"{{ "keys": "{}", "id": null }}"#, json_escape(key));
            assert!(json.contains(&entry), "missing unbound key {key}");
        }
        // Basic structural balance check (no extra crates needed).
        assert_eq!(
            json.bytes().filter(|&b| b == b'{').count(),
            json.bytes().filter(|&b| b == b'}').count()
        );
        assert_eq!(
            json.bytes().filter(|&b| b == b'[').count(),
            json.bytes().filter(|&b| b == b']').count()
        );
    }

    #[test]
    fn allowlist_excludes_editor_shim_and_traversal() {
        for ok in WT_ZIP_ALLOWLIST.iter().chain(WT_GENERATED_FILES.iter()) {
            assert!(is_allowed_rel_path(ok), "expected allowed: {ok}");
        }
        for bad in [
            "Microsoft.Terminal.Settings.Editor.dll",
            "Microsoft.Terminal.UI.Markdown.dll",
            "elevate-shim.exe",
            "WindowsTerminalShellExt.dll",
            "wt.exe",
            "CascadiaCode.ttf",
            "../wintop.exe",
            "settings/../WindowsTerminal.exe",
            "/WindowsTerminal.exe",
            r"settings\settings.json",
            "C:/Windows/System32/cmd.exe",
            "",
        ] {
            assert!(!is_allowed_rel_path(bad), "expected rejected: {bad}");
        }
    }

    #[test]
    fn task_arguments_quote_paths_with_spaces() {
        let exe = Path::new(r"C:\Program Files\wintop\wintop.exe");
        assert_eq!(
            task_arguments(exe),
            r#"-w new --title wintop --suppressApplicationTitle -- "C:\Program Files\wintop\wintop.exe""#
        );
        let args = launch_args(exe);
        assert_eq!(args.first().map(String::as_str), Some("-w"));
        assert_eq!(
            args.last().map(String::as_str),
            Some(r"C:\Program Files\wintop\wintop.exe")
        );
    }

    #[cfg(not(miri))]
    #[test]
    fn parent_pid_returns_nonzero_pid() {
        let ppid = parent_pid().expect("parent PID");
        assert_ne!(ppid, 0);
        assert_ne!(ppid, std::process::id());
    }

    #[test]
    fn relaunch_rule_requires_classic_tty_sibling_and_no_loop() {
        assert!(should_relaunch_in_portable(true, true, false, true));
        assert!(!should_relaunch_in_portable(false, true, false, true));
        assert!(!should_relaunch_in_portable(true, false, false, true));
        assert!(!should_relaunch_in_portable(true, true, true, true));
        assert!(!should_relaunch_in_portable(true, true, false, false));
    }
}
