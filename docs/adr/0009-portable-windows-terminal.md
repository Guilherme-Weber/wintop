# ADR 0009: Ship a hardened portable Windows Terminal instead of conhost

- **Status:** accepted
- **Date:** 2026-12-13

## Context

Since 2026-11-21, the installed no-UAC shortcut has opened `wintop.exe` directly, which Windows
hosts in the classic console (`conhost.exe`). That kept the package small (~3.5 MB) and meant the
elevated window could run only `wintop.exe`, with no tabs or shell-launch UI.

Measurements taken on 2026-12-13 on Windows 11 (Ryzen 7 5700X3D, RTX 5070 Ti; 60 s after 15 s
warm-up, `%` of all logical processors) showed both the performance ceiling and the limits of
`conhost`:

| Scenario | CPU | Private memory | Working set |
| --- | --- | --- | --- |
| **Ceiling:** Task Manager (`0.51%`) + MSI Afterburner (`0.12%`) | `0.62%` | `133.6 MB` | `219 MB` |
| `wintop` 1.7.2 in `conhost` (`0.03%` + `0.18%`) | `0.21%` | `41.9 MB` | `74 MB` |
| `wintop` in installed Windows Terminal (`0.03%` + `0.02%` + `0.01%`) | `0.05%` | `117.9 MB` | `174 MB` |
| **`wintop` in portable Windows Terminal 1.25.3131.0** (`0.03%` + `0.01%` + `0.01%`) | **`0.05%`** | **`121.3 MB`** | **`187 MB`** |

Capability probes (`DECRQM`, `DA1`, `CSI ? u`, `OSC 11`) also showed that `conhost` (build
10.0.26100.10248) ignores DEC synchronized output mode 2026 (`?2026;0$y`), lacks grapheme cluster
mode (`?2027`), Kitty keyboard protocol, `OSC 11` background query, and Sixel, and requires
GDI font-swapping workarounds (`src/ui/glyphs.rs`) whenever Consolas is active. Windows Terminal
1.25 supports all of those natively (`?2026;2$y`, `?2027;3$y`, `?0u`, `OSC 11`, Sixel) and cuts
combined CPU usage roughly 4× compared to `conhost`, while staying below the Task Manager +
Afterburner ceiling (`0.05%` vs `0.62%` CPU; `121.3 MB` vs `133.6 MB` private memory).

The user's requirements for the transition (2026-12-13):

1. `wintop` targets updated Windows 11 and should stop using `conhost` for the TUI (even when
   launched directly from `wintop.exe`, not only from the Start menu shortcut).
2. Keep the same window chrome: standard Windows title bar (minimize, maximize, close) with **no
   tab row**, and never modify the user's installed Windows Terminal settings.
3. Keep `start_maximized` configurable in `config.toml` and `F2` Options.

### Security audit of an elevated Windows Terminal window

Because the no-UAC scheduled task runs the host elevated, any UI path in Windows Terminal that
spawns a new tab, shell, browser, or editor would turn the shortcut into a UAC bypass. An
empirical audit of the official `Microsoft.WindowsTerminal_1.25.3131.0_x64.zip` (SHA-256
`273d6f1502eca1b5bd95c43f5d4d7ec72cc503df340102f8659717e5bead3437`, all 15 binaries Microsoft
Authenticode-signed) identified four concrete escape surfaces:

1. **Title-bar system menu (`Alt+Space` / right-click):** even with `showTabsInTitlebar: false`,
   `alwaysShowTabs: false`, and `alt+space` unbound, `WindowsTerminal.exe` appends a custom
   `Settings` item (`id = 0x1000`) to the window `HMENU`. Clicking it opens the Settings UI, which
   can open `settings.json` in an elevated editor or add a `cmd.exe` profile.
2. **Default keybindings (`defaults.json`):** 40+ built-in bindings open tabs, windows, panes, the
   command palette (`ctrl+shift+p`, which includes `> new-tab cmd`), settings (`ctrl+,`), profiles
   1–9, Quake mode, suggestions, web search, and context menus.
3. **JSON Fragment extensions (`%LOCALAPPDATA%\Microsoft\Windows Terminal\Fragments\`):** even in
   `.portable` mode (and even with the `LOCALAPPDATA` environment variable redirected), Windows
   Terminal queries `SHGetKnownFolderPath(FOLDERID_LocalAppData)` and loads user-writable
   fragments. Testing confirmed that fragments **cannot** define `actions` or `keybindings` and
   **cannot** override a profile's `commandline` or an explicit CLI command line, but they **can**
   register additional profiles.
4. **Clickable links and context menus:** `Ctrl+click` on detected URLs and the right-click
   context menu ("Search web", "Open CWD") can launch an elevated browser or Explorer.

## Decision

Replace `conhost` with a **hardened, trimmed portable copy of Windows Terminal** (`terminal\`,
marked with `.portable`) pinned by version and SHA-256, shipped alongside `wintop.exe` and
protected by the same Administrators-only ACL tree in `<Program Files>\wintop\`.

Defense in depth for the elevated host window:

- **Minimal binary allowlist (~27.8 MB extracted):** package only the 16 required files from the
  verified Microsoft ZIP (`WindowsTerminal.exe`, `OpenConsole.exe`, `OpenConsoleProxy.dll`,
  `TerminalApp.dll`, `TerminalConnection.dll`, `TerminalThemeHelpers.dll`,
  `Microsoft.Terminal.Control.dll`, `Microsoft.Terminal.Settings.Model.dll`,
  `Microsoft.Terminal.UI.dll`, `Microsoft.UI.Xaml.dll`, `Microsoft.UI.Xaml\Assets\...`,
  `resources.pri`, `CascadiaMono.ttf`, `CascadiaMonoItalic.ttf`, `defaults.json`, `NOTICE.html`).
  Explicitly **exclude** `Microsoft.Terminal.Settings.Editor.dll` (verified: WT runs normally
  without it and fails closed with `0xC0000409` if `WM_SYSCOMMAND 0x1000` is ever forced),
  `Microsoft.Terminal.UI.Markdown.dll`, `elevate-shim.exe`, `WindowsTerminalShellExt.dll`,
  `wt.exe`, `CascadiaCode*.ttf`, and profile icon folders.
- **Direct `WindowsTerminal.exe` execution:** the scheduled task runs
  `terminal\WindowsTerminal.exe -w new --title wintop --suppressApplicationTitle -- "<exe>"`
  directly (not `wt.exe`), so the process stays alive for the lifetime of `wintop`,
  `MultipleInstancesPolicy = IgnoreNew` works natively, and the launched binary never depends on
  `defaultProfile` or JSON fragments. The default profile runs only when the terminal is started
  on its own (an old taskbar pin, a double-click), unelevated: its command line is
  `schtasks /run /tn "wintop"` for the installed copy (`cmd /c start` with a UAC prompt for a
  portable one), never the `requireAdministrator` exe, which an unelevated terminal cannot start
  (0x800702E4). Taskbar pins whose target is the terminal or `wintop.exe` are rewritten as the
  Start menu shortcut at install, update and TUI start (`install::repair_taskbar_pins`).
- **Hardened `terminal\settings\settings.json` (Administrators-only ACL):** `showTabsInTitlebar:
  false`, `alwaysShowTabs: false`, `showTabsFullscreen: false`, `experimental.detectURLs: false`,
  `experimental.rightClickContextMenu: false`, `disableAnimations: true`,
  `warning.confirmCloseAllTabs: false`, `newTabMenu: []`, all built-in dynamic profile sources
  disabled, `profiles.defaults.hidden: true`, `historySize: 0`, `closeOnExit: "always"`, PowerShell
  and Command Prompt explicitly hidden, and every tab/window/pane/palette/settings/search/menu
  keybinding unbound (`"id": null`).
- **Runtime host-window hardening (`src/terminal.rs`):** on TUI startup, `wintop` resolves its
  parent PID via `NtQueryInformationProcess(ProcessBasicInformation)`, verifies its image path
  matches the sibling `terminal\WindowsTerminal.exe` (via kernel `SystemProcessIdInformation`, zero
  process handles), locates its `CASCADIA_HOSTING_WINDOW_CLASS` window, removes `0x1000`
  (`Settings`) from `GetSystemMenu` via `DeleteMenu`, applies `ShowWindowAsync(SW_MAXIMIZE)` when
  `start_maximized = true`, and passes the parent PID to the game detector so RTSS/ETW never treat
  the terminal's D3D11 AtlasEngine as a 3D game.
- **Always use the portable terminal for the TUI:** when `wintop.exe` is opened interactively in
  `conhost` (e.g. double-click on the portable EXE) and a sibling `terminal\WindowsTerminal.exe`
  exists, it relaunches itself inside the portable terminal; CLI commands (`--check`, `--json`,
  `--version`, `--help`, `--install`, `--uninstall`) and sessions already hosted inside an external
  terminal stay in place.

### Alternatives considered

- **Keep `conhost`:** ignores DEC 2026 synchronized output, uses ~4× more CPU (`0.21%` vs
  `0.05%`), needs GDI font-swapping hacks, and blocks modern terminal capabilities.
- **Use the user's installed Windows Terminal:** `showTabsInTitlebar` and `alwaysShowTabs` are
  global settings (cannot be scoped per window or profile), so removing the tab bar would alter
  every terminal window the user opens, and we could not harden or ACL-lock its `settings.json`.
- **Windows Terminal focus mode (`-F`):** hides the standard Windows title bar and window controls
  the user wants to keep.
- **Custom DirectWrite/Win32 window:** high maintenance cost and throws away `ratatui` terminal
  interoperability (`--check`, SSH/external terminal execution, text selection, clipboard).

## Consequences

- Distribution size grows from ~3.5 MB to ~13–15 MB compressed (~32 MB installed, including
  `wintop.exe`, PawnIO modules, and the trimmed Windows Terminal).
- `scripts/package.ps1`, `installer/wintop.iss`, `src/install/`, `src/update.rs`, and
  `scripts/regression.ps1` must carry, ACL-check, update, uninstall, and measure `terminal\`.
  Third-party notices must include Windows Terminal's `NOTICE.html` and Cascadia Mono (OFL).
- Upgrading the pinned Windows Terminal version requires re-running the security audit (checking
  `defaults.json` for new bindings, verifying `0x1000` system-menu ID and `Settings.Editor.dll`
  exclusion, and verifying Microsoft Authenticode + SHA-256).
- Private memory sits near the ceiling (`121.3 MB` vs `133.6 MB` for Task Manager + Afterburner),
  so future terminal features (e.g. Sixel) must be benchmarked against that budget.
- **Update, 2026-12-22:** the figure above predates Sixel graphs. Maximized at 1920x1080 with
  Sixel, the default, `wintop` and its terminal hold 215 to 220 MB of private memory, above the
  ceiling; with `graph_symbols = "braille"` they hold 122 MB. No terminal setting brings Sixel
  under it (`docs/benchmarks.md`). Decision: Sixel stays the default and its memory is accepted
  above the ceiling, for the look of the graphs; about 106 MB of it is resident, and the CPU
  stays far below the ceiling. `braille` remains the option that fits the budget.

## When to revisit

Reopen this decision if a future Windows Terminal version adds per-window `--no-tabs` /
`--settings-file` lockdown flags that remove the need to ship a copy, if an upstream change breaks
`.portable` isolation or introduces a new privilege-escape vector that cannot be disabled, or if
private memory grows past what was accepted on 2026-12-22 (220 MB maximized with Sixel a few
minutes after start, or 133.6 MB with `braille`).
