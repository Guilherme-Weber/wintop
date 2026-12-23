# Configuration and controls reference

**English** · [Português (Brasil)](pt-BR/configuration.md)

`wintop` stores its configuration in a single TOML file that is generated with comments on first run. Changes made inside the TUI (interval, theme, pool fold, game box visibility) are written back automatically while preserving your comments and formatting. Manual edits to the file apply within a few seconds without restarting `wintop`.

If the file contains a syntax error, `wintop` starts with defaults, shows a warning in the footer, and leaves your file untouched so edits are never lost.

## Config file location

| Mode | Path |
| --- | --- |
| Installed (`--install` or `setup.exe`) | `%APPDATA%\wintop\config.toml` |
| Portable (ZIP with `config.toml` next to `wintop.exe`) | `<wintop_dir>\config.toml` |

Debug logs (when `debug = true`) are written as `wintop-debug.log` in the same directory as `config.toml` and rotate at 2 MiB (`wintop-debug.log.1`).

## Configuration keys

| Key | Type | Default | Range or values | Description |
| --- | --- | --- | --- | --- |
| `interval_ms` | integer | `1000` | `100` to `10000` (100 ms steps) | Main collection and UI refresh interval. Changed live with `+` / `-`. |
| `theme` | string | `"default"` | `"default"`, `"nord"`, `"gruvbox"`, `"dracula"`, `"mono"` | Active color palette. Changed live in the `F2` Options menu. |
| `fold_pool` | string | `"auto"` | `"auto"`, `"fold"`, `"expand"` | Controls Storage Space member disks in the disk table (`auto` folds when more than 12 disks exist). Changed live in the `F2` Options menu. |
| `show_game` | bool | `true` | `true`, `false` | Shows or hides the game box (FPS and frametime) on the Overview tab. Toggled live with `f`. |
| `frametime_alert_ms` | float | `33.3` | `4.0` to `1000.0` | Frametime threshold (ms) above which spikes highlight in `frametime_spike` color (`33.3` ms = under 30 FPS). |
| `net_unit` | string | `"bits"` | `"bits"`, `"bytes"` | Network throughput display unit (`bits` matches Task Manager; `bytes` displays B/s, KB/s, MB/s). |
| `mouse` | bool | `true` | `true`, `false` | Enables mouse clicks on tabs, rows, and sort headers plus scroll wheel. Hold `Shift` while dragging to select text when enabled. |
| `start_maximized` | bool | `true` | `true`, `false` | Maximizes `wintop`'s own portable Windows Terminal window (or `conhost` fallback) on startup via `ShowWindowAsync`. Does not resize unrelated Windows Terminal windows. |
| `remember_window` | bool | `true` | `true`, `false` | Reopens the portable Windows Terminal window on the monitor and at the position it had when `wintop` closed (maximized on that monitor with `start_maximized`). A position on a monitor that is no longer connected is ignored. |
| `window_rect` | array | (none) | `[left, top, right, bottom]` | Last restored-window rectangle, kept up to date by `wintop` every 2 s while it runs (also when the window is closed with its X button). |
| `graph_symbols` | string | `"auto"` | `"auto"`, `"sixel"`, `"braille"`, `"block"` | How graphs and bars are drawn. `auto` draws Sixel images where the terminal supports them (the bundled Windows Terminal does) and braille elsewhere; `braille` draws text characters and `block` eighth-blocks, for terminals without braille. Maximized at 1920x1080, `braille` uses about half the RAM of Sixel and, on the Overview, a third of the CPU, terminal included ([`benchmarks.md`](benchmarks.md)). |
| `language` | string | `"en-US"` | `"en-US"`, `"pt-BR"` | Interface language (`pt-BR` uses comma decimal separators). System and driver error strings remain as reported by Windows. |
| `check_updates` | bool | `true` | `true`, `false` | Checks GitHub Releases once on startup and offers an Ed25519-verified in-place update when a newer version exists. |
| `debug` | bool | `false` | `true`, `false` | Writes all collector errors (including transient/tolerated ones) to `wintop-debug.log`. |
| `proc_user_col` | bool | `true` | `true`, `false` | Shows or hides the `User` column on the **Processes** tab. Toggled live in `F2` Options. |
| `proc_disk_col` | bool | `true` | `true`, `false` | Shows or hides the real `Disk` column (separate from logical `I/O`) on the **Processes** tab. Toggled live in `F2` Options. |
| `proc_net_cols` | bool | `true` | `true`, `false` | Shows or hides the `Net in` and `Net out` columns (network bytes received and sent per second by each process, in the unit of `net_unit`) on the **Processes** tab. They come from an ETW session that runs only while the columns are on screen; hide them to avoid its cost during very fast transfers. Toggled live in `F2` Options. |
| `proc_conns_col` | bool | `false` | `true`, `false` | Shows or hides the optional `Conns` column (per-process TCP/UDP socket count via `GetExtendedTcpTable`/`GetExtendedUdpTable`, zero process handles) on the **Processes** tab. The socket tables are read only while the column is on screen; if one cannot be read, the column shows `fail` and the cause appears in the table header. Toggled live in `F2` Options. |
| `proc_path_col` | bool | `true` | `true`, `false` | Shows or hides the `Path` column (executable path from class 148, as a DOS path) at the end of the **Processes** table; it takes the spare width and is the first column dropped on a narrow screen. Toggled live in `F2` Options. |
| `graph_window` | string | `"auto"` | `"auto"`, `"1m"`, `"5m"`, `"15m"` | Time window shown by **Overview** graphs (`auto` = 1 sample per sub-column; fixed windows use peak-preserving max-pooling and a 5 s coarse ring for short refresh intervals). Cycled live with `w` or in `F2` Options. |
| `cpu_temp_alert_c` | integer | `90` | `0` (off) or `50` to `115` | CPU temperature threshold (°C) for **Events** tab alerts (with 2 °C hysteresis). Changed live in `F2` Options. |
| `gpu_temp_alert_c` | integer | `85` | `0` (off) or `50` to `115` | GPU temperature threshold (°C) for **Events** tab alerts (with 2 °C hysteresis). Changed live in `F2` Options. |
| `fps_drop_alert_pct` | integer | `30` | `0` (off) or `10` to `90` | Percentage drop below rolling game FPS average that logs an **Events** tab alert (with 10 s cooldown). Changed live in `F2` Options. |
| `[rtss] ignored` | array of strings | 14 defaults | Lowercase `.exe` names | Executables hooked by RTSS that are never treated as the active game (browsers, overlays, Electron apps, `windowsterminal.exe`). |
| `[colors]` | table | empty | `"#rrggbb"` hex strings | Per-token overrides layered over the selected `theme`. |

### Complete example `config.toml`

```toml
interval_ms = 1000
theme = "default"
fold_pool = "auto"
show_game = true
frametime_alert_ms = 33.3
net_unit = "bits"
mouse = true
start_maximized = true
remember_window = true
graph_symbols = "auto"
language = "en-US"
check_updates = true
debug = false
proc_user_col = true
proc_disk_col = true
proc_net_cols = true
proc_conns_col = false
proc_path_col = true
graph_window = "auto"
cpu_temp_alert_c = 90
gpu_temp_alert_c = 85
fps_drop_alert_pct = 30

[rtss]
ignored = [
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
]

[colors]
# border = "#4b5263"
# high = "#ff8a65"
```

## Themes and `[colors]` overrides

`wintop` includes five built-in themes:

- `default`: dark neutral borders with an indigo-to-violet-to-coral load gradient (`#1E1B4B` → `#7E57C2` → `#FF8A65`).
- `nord`: Nord arctic palette.
- `gruvbox`: Gruvbox warm dark palette.
- `dracula`: Dracula high-contrast palette.
- `mono`: grayscale palette that keeps only collector failures in red and uses distinct empty-bar tracks (`⣀`) plus inverted selection.

Setting the `NO_COLOR` environment variable switches to monochrome rendering automatically.

Any individual color token can be overridden under `[colors]` using `"#rrggbb"` format:

| Category | Available keys |
| --- | --- |
| UI chrome and states | `border`, `title`, `text`, `label`, `accent`, `ok`, `warn`, `neutral`, `fail`, `selected`, `dim` |
| Load gradient | `low`, `mid`, `high` |
| Network | `net_send`, `net_recv` |
| Game / FPS | `fps`, `fps_over`, `fps_low`, `frametime`, `frametime_spike`, `game` |
| GPU video engines | `encode`, `decode` |
| RAM segments | `ram_in_use`, `ram_compressed`, `ram_modified`, `ram_standby` |
| VRAM segments | `vram_app`, `vram_compositor`, `vram_browser`, `vram_system`, `vram_kernel` |
| Disk alerts | `disk_low` (free space under 10%) |

> [!NOTE]
> Collector failure states always stay distinct so a missing sensor cannot silently blend into neutral gray text.

## Keyboard and mouse controls

### Global controls

| Input | Action |
| --- | --- |
| `1` – `5` or `Tab` / `Shift+Tab` | Switch tabs: **Overview**, **Processes**, **GPU**, **Sensors**, **Events** |
| `+` / `-` | Decrease or increase refresh interval in 100 ms steps (saved to `config.toml`) |
| `p` or `Space` | Pause or resume screen updates (collectors keep running in the background) |
| `F2` | Open or close the **Options** menu (also clickable via `[F2 Options]` in the tab bar): theme, language, graph symbols, network unit, mouse, start maximized, refresh interval, graph window, game box, Storage Space folding, process tree, `User`, `Disk`, network, and `Conns` process columns, frametime and event alert thresholds, update checks, debug log, and open config folder (changes save immediately to `config.toml`) |
| `r` | Reset session min/max values, the temperature history and the game FPS/frametime history |
| `g` | Switch active GPU when more than one GPU is present (**Overview** and **GPU** tabs) |
| `?` | Open or close the scrollable help overlay |
| `q` or `Ctrl+C` | Quit cleanly (`Esc` closes modals, filter, or zoom, and does not exit at top level) |

### Tab-specific controls

| Tab | Input | Action |
| --- | --- | --- |
| Overview | `z` | Zoom one panel to full tab; press `z` to cycle panels, `Esc` to restore |
| Overview | `f` | Hide or show the game box (reclaims space for CPU, GPU, and disks; saved to `config.toml`) |
| Overview | `w` | Cycle Overview graph time window (`auto`, `1 min`, `5 min`, `15 min`; saved to `config.toml`) |
| Processes, GPU | `↑` / `↓`, `j` / `k`, `PgUp` / `PgDn`, `Home` / `End` | Move row selection |
| Processes, GPU | `←` / `→` | Change sort column |
| Processes, GPU | `i` | Invert sort direction |
| Processes, GPU | `/` then type (`Esc` clears) | Filter rows by process name or PID (supports bracketed paste) |
| Processes | `Enter` | Open the live **Process detail** modal (executable path, on-demand command line via `c` skipped on active games/RTSS-hooked apps, user, session, parent, start time, priority, threads, handles, CPU/user/kernel times, context switches, peak/virtual memory, hard faults, real disk vs logical I/O, per-process TCP/UDP connections with `r` to refresh, and live CPU/RAM mini-graphs) |
| Processes | `e` | Toggle parent/child process tree view |
| Processes | `o` | Opens the folder of the selected process's executable in Explorer, with the file selected (the path comes from the kernel by PID; the process is not opened) |
| Processes | `Del` | Terminate selected process after confirmation modal |
| Processes | `a` | CPU affinity of the selected process or its tree: a grid of CPU threads (arrows or `h` `j` `k` `l` move, `Space` toggles, `a` all, `c` clear, `v` invert, `e` even threads on SMT CPUs, `Tab` switches between the process and its tree, `Enter` applies, `Esc` cancels) |
| Processes | `n` | Priority of the selected process or its tree (`↑` / `↓` choose, `Tab` switches between the process and its tree, `Enter` applies; `Realtime` asks for confirmation with `y`) |
| GPU | `Enter` | Inspect loaded GPU runtimes of selected process on demand (skipped on RTSS-hooked apps) |
| Sensors | `↑` / `↓`, `PgUp` / `PgDn`, `Home` / `End` | Scroll sensor table |
| Sensors | `z` | Cycle the view: table with temperature graphs, graphs only, table only (`Esc` returns to the first) |
| Events | `↑` / `↓`, `j` / `k`, `PgUp` / `PgDn`, `Home` / `End` | Scroll session event log (newest first) |
| Events | `←` / `→` | Filter events by category (**All**, **GPU**, **CPU**, **Game**, **Disk**) |
| Events | `c` | Clear recorded events |

### Mouse controls

When `mouse = true`:

- Click tab headers to switch tabs, or click `[F2 Options]` to open and close the options menu (click sections, rows, or `◀`/`▶` inside the menu).
- Click table rows to select them, or click column headers to sort and invert.
- Use the scroll wheel to scroll lists and the **Sensors** tab.
- Hold `Shift` while dragging to copy text from the terminal.

## CLI options

```powershell
wintop                  # Launch the TUI (first run of an uninstalled copy asks Install or Portable)
wintop --check          # Run two warm-up/measurement cycles and print the status of every metric
wintop --check --json   # Emit the report as JSON: one entry per metric with a stable key (memory.standby, disk.3.free)
wintop --install        # Copy to C:\Program Files\wintop, register Apps entry, and create no-UAC shortcut
wintop --uninstall      # Remove scheduled task, shortcut, Apps entry, and installed files
wintop --version        # Print version (-V also supported)
wintop --help           # Print CLI usage (-h also supported)
```
