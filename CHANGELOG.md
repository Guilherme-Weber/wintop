# Changelog

**English** · [Português (Brasil)](CHANGELOG.pt-BR.md)

All notable changes to this project. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Fixed

- **ETW sessions of other programs:** when another program stopped the ETW session behind the FPS
  or the `Net in` / `Net out` columns, `wintop` could later stop, or enable its providers in, the
  session that Windows had started next with the same number. Sessions are now stopped by name.
- **FPS after its ETW session is stopped:** the game panel now shows the failure and uses the RTSS
  sources, as it already did when the session could not start.

## [1.12.3] - 2026-12-25

### Fixed

- **Processes sorted by a hidden column:** hiding the column the table was sorted by left the list
  in an order that no header showed. It now goes back to the default order (CPU).
- **Failures missing from the footer:** a failure of the socket tables (`Conns`) or of the network
  session (`Net in` / `Net out`) was red in the Processes tab but absent from the footer count and
  from `wintop-debug.log`.
- **Terminal background after a failed start:** with a theme that sets its own background, an
  error while opening left the terminal with that color.
- **Portable update without the `.portable` marker:** updating a portable copy that had lost the
  marker of its own terminal did not write it again when the terminal version was the same.
- **Theme lost with `NO_COLOR`:** with the `NO_COLOR` variable set, saving any other option
  replaced the configured theme with `mono` in `config.toml`.
- The `active` header of the disks graph was in English in the pt-BR interface.

## [1.12.2] - 2026-12-24

### Fixed

- **Several Storage Spaces pools:** with two or more pools, the member disks of all of them were
  listed under the last virtual disk, without a temperature for any virtual disk. Each virtual
  disk now has its own members, their count when folded and their highest temperature.

## [1.12.1] - 2026-12-23

### Fixed

- **`subst` letters counted as drives:** a letter that `subst` pointed to a whole drive appeared
  next to the real one (`D: X:`) and the free space of the disk was added twice. Only letters of
  real volumes are listed now.
- **Leftover pixels under a graph:** when a text line appeared in or left a box (a game opening,
  for example) and its graph became shorter, a few pixel rows of the taller graph stayed under
  the new one.

## [1.12.0] - 2026-12-22

### Added

- **Network per process:** the Processes tab has two new sortable columns, `Net in` and
  `Net out`, with what each process receives and sends per second (in the unit of `net_unit`).
  The numbers come from the Windows kernel network events, without opening any process, and are
  collected only while the columns are on screen. On by default (`proc_net_cols`, also in `F2`
  Options -> Processes).

### Changed

- **More compact per-core grid:** the clock of each logical processor now shares the line with
  its usage in narrower cells too (the unit shortens to `GHz` without the space or to `G` when
  the cell is tight), which gives the freed line to the graph.
- **Only the part of a graph that changed is redrawn:** a Sixel graph or bar used to be sent
  whole on every change, and Windows Terminal repaints a whole screen row, text included, for
  every row an image touches. Now a graph sends the rows from its highest peak to its base, and a
  bar the columns or rows that moved. The pixels on screen are the same.
- **Less work while nobody looks:** the process and GPU lists stop being collected while the
  window is minimized (unless a detail panel is open) or the screen is paused, and are read again
  at once when it comes back. Waiting for a key no longer wakes the console host ten times a
  second.
- **Fewer GPU driver calls:** fan speeds are read every 2 s, and the thermal margin when the core
  temperature changes (or every 5 s).

## [1.11.2] - 2026-12-21

### Changed

- **Less work for the terminal while drawing:** each frame now reaches Windows Terminal in a
  single write; nothing is drawn while the window is minimized (history, session min/max and
  events keep recording, and the screen is redrawn on restore); Sixel graphs and bars that look
  the same as the ones on screen are not sent again, and the 250 ms FPS updates redraw only the
  text. Mouse drags and button releases no longer wake the UI, and a paused screen no longer
  redraws for the clock.
- **Less memory and fewer copies:** graph histories store 32-bit samples in ring buffers that
  are never shifted, series that never had data hold no memory, process lists are shared
  between the collector and the UI instead of copied, large query buffers shrink back after a
  spike, game buffers are released when the game closes, and `config.toml` is no longer kept in
  memory after loading (a save reads the file again and keeps its comments).
- **Fewer allocations in the UI and the collectors:** text sanitizing, formatting, translation,
  table filters and hidden tabs avoid per-frame allocations; the Processes order and tree and
  the wrapped Events lines are cached; off-screen columns are skipped. ETW asks Windows for only
  the DXGI and PresentMon events wintop reads (falling back to the PID filter alone if Windows
  refuses the event filter) and hands them over once per buffer; RTSS, PDH, NVML, VRAM, socket,
  path and disk temperature reads reuse their buffers.
- **Disk temperature:** a USB bridge with neither a temperature sensor nor SMART pass-through is
  no longer opened again every 60 s, and awake drives skip one liveness query per read.
- **Dependencies:** `autocfg` 1.5.1 → 1.5.2 in `Cargo.lock`.

## [1.11.1] - 2026-12-20

### Fixed

- **Taskbar pin made before 1.11.0, or pinned from a window that had not taken wintop's
  identity yet:** it still started the portable Windows Terminal on its own, unelevated, which
  failed with 0x800702E4 ("requires elevation"). wintop now rewrites such a pin in place as its
  no-UAC Start menu shortcut when it starts and when it is installed or updated, so the pin
  opens wintop and shares one taskbar button with its window. A terminal started on its own also
  runs the `wintop` task (UAC prompt for a portable copy) instead of failing.

## [1.11.0] - 2026-12-20

### Added

- **Remembered window position:** wintop reopens on the monitor and at the position its window
  had when it closed, maximized on that monitor with `start_maximized` (the default). The
  position is saved every 2 s while wintop runs, so closing the window with its X button keeps it
  too; a monitor that is no longer connected falls back to the normal start. `remember_window =
  false` in `config.toml` turns it off.

### Fixed

- **Taskbar pin:** pinning the open wintop window pinned the bare portable Windows Terminal, which
  starts unelevated and failed with "The requested operation requires elevation" (0x800702E4); a
  shortcut pinned from the Start menu also showed as a second button next to the open window.
  wintop now gives the terminal window and the Start menu shortcut the same taskbar identity, so
  they share one button, and pinning the open window stores the `wintop` task (no UAC prompt;
  the exe itself for a portable copy). An in-app update rewrites the Start menu shortcut too.
  An old pin made from the window must be unpinned once and pinned again.

## [1.10.0] - 2026-12-20

Updating inside wintop from 1.9.x carries everything; the setup is only needed by new installs and
by updates from 1.7.x or older.

### Added

- **Hardware box over the Processes and GPU tables:** the **Processes** tab shows the Overview
  CPU + memory box above the table, and the **GPU** tab shows the full GPU + VRAM box (usage graph,
  engines, clocks, temperature and thermal margin, power, fans, PCIe), not only VRAM. The box
  takes about 40% of the tab, never less than the 23 rows its full detail needs, and the table
  keeps at least 12; a window under 37 rows shows the table alone, as before. Under the GPU box
  the table no longer repeats the VRAM bar and adapter line. The data were already collected:
  only the drawing is added.

### Changed

- **Faster Sixel graph encoding:** about 35% less time per frame encoding the pixel graphs, with
  the same output byte for byte (a test pins the bytes of a full Overview frame). Numbers are
  written without the formatting machinery, and the empty part of each graph column is skipped
  instead of tested pixel by pixel.

## [1.9.2] - 2026-12-14

The program itself is unchanged from 1.9.1; this version ships the installer built by Inno Setup 7.
Updating inside wintop from 1.9.x carries everything; the setup is only needed by new installs and
by updates from 1.7.x or older.

### Changed

- **Installer built with Inno Setup 7.1.1 as a native 64-bit setup:** `wintop-<version>-setup.exe`
  is now an x64 executable (`SetupArchitecture=x64`, high-entropy ASLR) compiled by the 64-bit
  Inno Setup 7 edition, pinned in `scripts/ensure-inno.ps1` (SHA-256 and the `Pyrsys B.V.`
  Authenticode signer checked before it runs). `scripts/package.ps1` refuses an older ISCC, and
  `scripts/check-deps.ps1` tracks the Inno Setup 7 line. What the setup installs is unchanged.

## [1.9.1] - 2026-12-13

1.8.0 was not published (the tag exists, without a release), and 1.9.0 was published a few hours
before this version: these notes cover everything since 1.7.2, plus the updated Inno Setup 6.7.4
installer compiler, CI tooling, and lockfile.

**Updating from 1.7.x or older inside wintop** replaces only `wintop.exe` and `modules\`: the
older updater predates the bundled terminal, so wintop keeps running in `conhost`. Run
`wintop-1.9.1-setup.exe` once to get the portable Windows Terminal; updates from 1.9.x on carry
`terminal\` and move the scheduled task to it.

### Added

- **Pre-release supply-chain audit script (`scripts/check-deps.ps1`):** read-only check verifying
  `cargo audit`, eligible lockfile updates, Rust toolchain, pinned Windows Terminal / PawnIO / Inno
  Setup, CI tools, and SHA-pinned GitHub Actions against upstream stable releases with 7-day
  cooldown awareness.

- **Native Sixel pixel-resolution graphs & precision bars (default via `graph_symbols = "auto"`):**
  - Renders time-series graphs, horizontal meters, vertical thermometers, and segmented RAM/VRAM bars
    as pixel-resolution Sixel graphics in Windows Terminal 1.25 (falling back cleanly to braille on
    modals or terminals without Sixel).
  - Features 48-stop smooth gradients with 1D vertical error diffusion (preserving horizontal RLE for
    < 4 KB per graph and ~0.16% total CPU even under 100% CPU load), analytic sub-pixel/slope
    anti-aliasing, darker matching `under` series (CPU kernel time and real FPS under frame gen),
    opaque `#0` background redraws, per-item diffing, and surgical vacated-cell erasure.
- **Windows Terminal 1.25 protocol & visual upgrades:**
  - Startup VT capability probe (`DECRQM ?2026`, Kitty keyboard `CSI ? u`, `OSC 11`, `CSI 16 t`,
    `DA1`) with `theme = "auto"` (syncs with the light/dark terminal background via `OSC 11`),
    taskbar update progress (`OSC 9;4`), `OSC 52` clipboard fallback, and
    vector box-drawing polish (`├─`/`╰─` tree branches, `├`/`┤` section T-junctions, `┆`/`┄` subtle
    internal dividers).
- **Docked bottom detail drawers (`Enter` on `2 Processes` & `3 GPU`):**
  - Two-column layout (metrics left + vertical divider + tall live Sixel/braille graphs right) with
    pinned focus until closed (`Enter`, `Esc`, `[× close]`, or switching tabs).
  - New `3 GPU` Process Detail drawer opens with zero process handles (ADR 0004) and supports
    on-demand `[r]` GPU runtime inspection (skipping active game and RTSS-hooked processes); `3 GPU`
    table splits `CPU%` and `RAM` into separate columns and adds `Path`.
- **`Usage % color` setting (`color_usage_pct` in `config.toml` and `F2 Options -> Interface`):**
  - Consistently toggles graph-gradient coloring across all usage percentage readouts (CPU total,
    per-core `C0..C15`, GPU main, GPU engines, Disks `act%`, Processes/GPU tables, detail drawers,
    and bar `(xx%)`).
- **Proportional right-border scrollbars (`┃`)** on `2 Processes`, `3 GPU`, and `4 Sensors`.

### Changed

- **Portable Windows Terminal replaces `conhost` (ADR 0009):** `wintop` now bundles a trimmed,
  hardened portable copy of Windows Terminal (`1.25.3131.0`, verified by SHA-256 and Microsoft
  Authenticode, ~8.1 MB installer / ~11.4 MB ZIP) with `.portable` isolation, standard Windows
  title bar without tabs, Cascadia Mono, DEC synchronized output (mode 2026), and ~4× lower host
  CPU than `conhost` (`0.05%` vs `0.21%`) without touching the user's installed Windows Terminal.
  - **Elevated-window hardening:** omits `Microsoft.Terminal.Settings.Editor.dll` (fail-closed),
    `elevate-shim.exe`, `WindowsTerminalShellExt.dll`, and `wt.exe`; launches `WindowsTerminal.exe`
    directly from the no-UAC scheduled task; disables URL detection, right-click menu, dynamic
    profile sources, and 45 escape-capable keybindings in ACL-protected `terminal\settings\settings.json`;
    and removes the `0x1000` `Settings` item from the title-bar system menu at runtime.
  - **Runtime & migration:** opening `wintop.exe` interactively in `conhost` hands off
    automatically to the sibling portable terminal; `start_maximized` maximizes the portable host
    window via `ShowWindowAsync`; the parent `WindowsTerminal.exe` PID (and `windowsterminal.exe`
    in `[rtss] ignored`) is excluded from game detection; legacy GDI `conhost` font swapping is
    removed; auto-updates unpack `terminal\` and migrate existing scheduled tasks automatically.
- **`4 Sensors` side-by-side overhaul:** all text sensors grouped on the left pane and tall
  temperature history graphs stacked on the right pane.
- **Overview layout & table alignment polish:** balanced 2-line RAM legend (active vs cached/free),
  fixed-width `net` speed columns (`↑` stacked over `↓` with inline `scale`), symmetric right-aligned
  `temp` column padding in `disks`, and refined column alignment on `2 Processes` and `3 GPU`.
- **Installer & build tooling updates:** updated pinned Inno Setup to `6.7.4` (verified by SHA-256
  and `CN=Pyrsys B.V.` Authenticode; `scripts/ensure-inno.ps1` now upgrades older preinstalled
  runner versions such as `6.7.1`, picking up the `RedirectionGuard` fix for
  `postinstall`/`runasoriginaluser` child processes), updated `cargo-llvm-cov` in CI to `0.9.4`
  (pinned SHA-256), and refreshed eligible `Cargo.lock` transitive dependencies outside the 7-day
  cooldown (`cc`, `console`, `find-msvc-tools`, `memchr`, `signal-hook-registry`).

### Fixed

- **Overview game detection layout stability:** latched Overview `top_h` and computed GPU snap
  overhead independently of `game_pid`, preventing the `game` box from jumping by 1 line when a
  game starts, allocates VRAM, throttles, or exits.
- **Sleeping Storage Space disks at startup:** query `IOCTL_DISK_GET_DRIVE_LAYOUT_EX` on the
  metadata-only (`access = 0`) handle served from `partmgr.sys`'s kernel cache without spinning up
  sleeping HDDs, keeping sleeping pool members grouped under the Storage Space from the first frame.
- **Game box** without frame generation (Vulkan with Reflex): fall back to Reflex `PRESENT_START` /
  `PRESENT_END` markers for CPU busy / wait when no DXGI swap-chain events arrive.
- **Tables** (`fit`): split spare width evenly across multiple `fill` columns instead of letting
  each claim the entire remainder.

## [1.7.2] - 2026-12-13

### Fixed

- **Game box** with frame generation: CPU busy / wait followed the presented frames, the
  generated ones included (5.3 / 0.3 ms with DLSS frame generation 3x at 60 real FPS). They now
  come from the game's own Reflex present markers, one per real frame, as in PresentMon, and are
  hidden in a game with frame generation but without Reflex markers.
- **Game box** without the RTSS GPU time (Vulkan games): the verdict line read "limited by not
  available in this game"; it now reads "limited by n/a (not available in this game)".

## [1.7.1] - 2026-12-13

### Added

- **Processes** tab: `Path` column with each executable's path (class 148, shown as a DOS path),
  sortable, at the end of the table where it takes the spare width; on by default
  (`proc_path_col`, also in `F2` Options -> Processes) and the first column dropped on a narrow
  screen.

### Changed

- **Overview** net box: the graph `scale` label moved from its own row above the graph to the
  right end of the rate line (`↑ ... max ...  ↓ ... max ...`), so the graph gets that row back and
  upload and download stay the same height. It keeps its own row only when the rate line has no
  room for it.

### Fixed

- **Processes** tab (elevated): the `Name` column showed the full NT path
  (`\Device\HarddiskVolume5\...\app.exe`), because class 148 puts the whole path in
  `ImageName`. The name is the file name again, which also fixes what compared it: ending a
  process, affinity and priority failed with "already exited" (the identity check reads only the
  file name), the critical-process list no longer matched, and the GPU tab showed paths as
  process names.

## [1.7.0] - 2026-12-12

### Added

- **Processes** tab (network connections): reads per-process IPv4/IPv6 TCP and UDP sockets via
  `GetExtendedTcpTable` / `GetExtendedUdpTable` (`OWNER_PID`, zero process handles — anticheat-safe),
  displaying a summary and sorted endpoints (`ESTABLISHED`, active TCP, `LISTEN`, UDP) live inside
  the **Process Detail** modal (`Enter`, press `r` to refresh) plus an optional sortable `Conns`
  column (`proc_conns_col`, default `false`, toggleable in `F2` Options -> Processes). The socket
  tables are read only while that column is on screen, and a table that cannot be read shows
  `fail` with its cause in the table header instead of a count of 0.
- **Game box** (ETW): measures **CPU busy / CPU wait** via `DXGI Present_Stop` (event 43, paired
  per thread with `Present_Start` following PresentMon definitions) and **approximate render
  latency** via NVIDIA Reflex PCL (`SIMULATION_START` → `PRESENT_END` matched by `FrameID`,
  explicitly labeled `approx.` since display scanout is not included). Both appear in the Overview
  game box when available and in `--check --json` (`fps.game.cpu_time`, `fps.game.render_latency`).
- **Events** tab (`5 Events`): dedicated 5th tab recording up to 200 session transitions in reverse
  chronological order — GPU throttling (excluding `idle` and normal APU `power cap`, updating
  duration and peak watts in place), CPU and GPU temperature alerts (with 2 °C hysteresis), game
  session start/stop, FPS drops below the rolling average (with warm-up and 10 s cooldown), SMART
  predicted disk failures, and disks below 10% free space. Includes category filtering (`←`/`→`:
  All, GPU, CPU, Game, Disk), scrolling, clearing (`c`), and live-editable thresholds in `F2`
  Options -> Alerts and events (`cpu_temp_alert_c`, `gpu_temp_alert_c`, `fps_drop_alert_pct`).
- **Overview** graph time window (`w` on Overview or `F2` Options -> Overview, persisted as
  `graph_window` in `config.toml`): switch live between `auto` (panel width), `1 min`, `5 min`,
  and `15 min` with peak-preserving max-pooling and a secondary 5 s coarse ring buffer so 5 min
  and 15 min windows still work at 100 ms refresh intervals. Active fixed windows display a subtle
  label (`1 min`, `5 min`, `15 min`) in panel borders.
- **GPU** (NVIDIA): reads the thermal margin to the maximum operating temperature (the
  `nvidia-smi` T.Limit; throttling starts 2 °C past it) via `nvmlDeviceGetMarginTemperature`
  (loaded from `System32\nvml.dll`), shown as `(margin X °C)` in the Overview GPU box, tracked
  with session min/max under **Thermal margin** on the **Sensors** tab, and emitted as
  `gpu.N.temp_margin` in `--check --json` (neutral when unsupported by the driver or vendor).
- **Processes** tab: upgraded collection to `NtQuerySystemInformation(SystemFullProcessInformation)`
  (class 148, zero process handles, automatic fallback to class 5 when non-elevated), adding
  sortable `User` and real `Disk` columns (toggleable in `F2` Options -> Processes and saved as
  `proc_user_col`/`proc_disk_col`) plus a live **Process Detail** modal (`Enter`) showing kernel
  image path, on-demand command line (`c`, `PROCESS_QUERY_LIMITED_INFORMATION` only and refused on
  games/RTSS-hooked apps), account, session, parent, start time, priority, CPU user/kernel time,
  context switches, private/peak/virtual memory, hard faults, real disk vs total I/O, Store
  package, and live CPU/RAM mini-graphs.
- Interactive **Options** menu (`F2` or clickable `[F2 Options]` button in the tab bar) organized
  into five sections (*Interface*, *Overview*, *Processes*, *Alerts and events*, *Updates and
  debug*). Changes apply immediately and persist to `config.toml` (keeping comments, `[rtss]`, and
  `[colors]`), including live theme/language/symbol/unit/mouse/debug switches, frametime alert
  presets, Storage Space folding, and an action to open the configuration folder in Explorer.

### Changed

- Color theme (`t`) and Storage Space folding (`d`) moved from top-level shortcuts into the
  **Options** menu.

### Fixed

- **Processes** tab (`o` — open file location): runs off the UI thread so checking a path on a
  sleeping HDD or slow drive cannot stall the interface; shows the friendly "already exited" toast
  when the process exits right before the query; translates all `o` error toasts in `pt-BR`; and
  handles redirected `\Device\Mup\;...` network-drive paths.

## [1.6.3] - 2026-12-12

### Added

- **Processes** tab: `o` opens the folder of the selected process's executable in Explorer,
  with the file selected. The path comes from the kernel by PID
  (`SystemProcessIdInformation`), so the process is never opened: it works the same on games,
  apps with the RTSS hook and protected processes.
- The configuration and controls guide is also in Portuguese
  ([docs/pt-BR/configuration.md](docs/pt-BR/configuration.md)), and both versions now list the
  affinity (`a`) and priority (`n`) keys of the Processes tab and the views of the Sensors tab
  (`z`).

### Fixed

- Sizes and rates just below a unit change no longer show the next unit's worth: 1,048,575
  bytes reads `1.0 MB` (was `1024.0 KB`) and 999.97 bit/s reads `1.0 Kbps` (was `1000 bps`).

## [1.6.2] - 2026-12-11

### Changed

- CPU affinity and priority (`a` and `n` on the Processes tab) now work on games and on any 3D
  app with the RTSS hook (for example, your own programs that draw with the GPU), which used to
  be refused with "3D app with the RTSS hook". These changes only open the process with
  `PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION` (the same access Task Manager
  uses, without reading memory); if Windows or the anticheat denies access, the process shows as
  `protected`. Critical system processes stay blocked, and reading the runtimes on the GPU tab
  (which reads process memory) keeps the anticheat rule.

## [1.6.1] - 2026-12-10

### Security

- `toml_edit` 0.23 -> 0.25: includes the fix for a panic when reading integers with a base, an
  underscore and an invalid character (0.24.1); `config.toml` goes through this parser. The
  configuration file now also accepts TOML 1.1 syntax (multiline inline tables, trailing comma).
- Dependencies updated: `windows` 0.62 -> 0.101 (Win32 `BOOLEAN` fields are now `u8`; changes in
  `power.rs` and `userfile.rs`), indirect crates in `Cargo.lock` (within the 7-day window; `serde`
  stays at 1.0.228 because 1.0.229 was yanked by its author), Rust 1.100.1 and `cargo-audit`
  0.23.0 in CI. No visible change: elevated `--check` with the same 219 metrics and states as
  1.6.0, equivalent CPU time and collection times, executable of the same size.

## [1.6.0] - 2026-12-09

### Added

- **Sensors** tab: a `temperatures` panel with graphs over time for **every measured
  temperature** (CPU Tctl/Package, CCDs/cores, every GPU and every disk), sampled at low
  frequency (5 s buckets that keep the peak of each interval, up to 1 hour of continuous history
  with automatic max-pooling so past peaks are not lost). `z` switches between split view,
  full-screen graphs and table only (`Esc` goes back to the default; `r` resets the history with
  the min/max).
- **Processes** tab: interactive **CPU affinity** popup (`a`) with a selectable grid of threads
  (`↑↓←→`/`hjkl` and mouse navigation, `Space` toggles, `a` all, `c` clear, `v` invert, `e` even
  threads/physical cores on SMT CPUs) and `Tab` to switch between **this process only** and **the
  whole process tree** (`parent + create`).
- **Processes** tab: interactive **process priority** popup (`n`) for the selected process or its
  whole subtree (`Low`, `Below normal`, `Normal`, `Above normal`, `High`, `Realtime`), with an
  explicit confirmation (`y`) for `Realtime` and a full `pt-BR` translation.
- Affinity and priority control (`src/collect/proc_ctl.rs`) strictly on demand (the continuous
  listing still opens no handle), with least privilege (`PROCESS_QUERY_LIMITED_INFORMATION` /
  `PROCESS_SET_INFORMATION`), an identity check (`pid + name + create`), critical system
  processes blocked and anticheat protection (never opens the active game or PIDs with the RTSS
  hook).

## [1.5.0] - 2026-12-09

### Added

- Native telemetry for AMD GPUs through ADLX (`amdadlx64.dll`), complemented by ADL2
  (`atiadlxx.dll`, `ADL2_New_QueryPMLogData_Get`) and Windows PnP PCIe properties
  (`DEVPKEY_PciDevice_CurrentLinkSpeed`/`Width`), loaded on demand only when an AMD adapter
  (`0x1002`) is present and matched to DXGI by LUID (PCI as fallback): name, driver, VBIOS, usage,
  temperature, clocks (graphics, memory, VCN video), power (shown as `APU pkg` / `pacote APU` on
  integrated APUs), fans (with a dedicated neutral state on iGPUs), PCIe link, memory activity
  (dGPUs) and throttle reasons (`power cap`, `HW thermal`, `current limit`).
- AMD Zen 3+ Rembrandt CPUs (`19h`, `40h–4Fh`, validated on a Ryzen 7 7735HS): Tctl and package
  power through PawnIO, plus the neutral state `monolithic APU (no CCD sensors)` for the CCDs.
- Native Wi-Fi telemetry (`wlanapi.dll`, opened only when an 802.11 interface is present, with a
  5 s cache to keep the fast thread quick): SSID, standard (`Wi-Fi 4/5/6/6E/7`), band and
  channel, signal in % and RSSI in dBm, security and negotiated TX/RX rates in the network box
  and in `--check`.
- Battery and AC power telemetry for laptops (`GetSystemPowerStatus` +
  `CallNtPowerInformation(SystemBatteryState)`, 5 s cache): a compact indicator on the top bar
  (`AC 97%`, `BAT 74% -15.4W 2h35m`), a `Battery` group on the Sensors tab (charge and power
  min/max) and a `Power` section in `--check`. Hidden automatically on desktops without a battery.
- Unified mode for integrated APUs: a single VRAM bar (`fixed` + `from RAM`) on the Overview and
  GPU tabs, and a `GPU` segment in the RAM bar showing the shared RAM allocated by the iGPU (with
  the reserved fixed VRAM in the legend).
- Unified video on AMD VCN GPUs (`*Codec*` without a dedicated `*Encode*` engine): one `codec`
  graph instead of duplicate `encode`/`decode`, freeing the third graph of the grid for the
  second busiest GPU engine (other than 3D and video), and `Codec` instead of `Enc`/`Dec` on the
  GPU tab.

### Changed

- Distinct visual severity for GPU throttle reasons (Overview and Sensors tabs): thermal/HW limits
  (`HW thermal`, `SW thermal`, `HW slowdown`, `HW power brake`) are highlighted in `high` + bold;
  `power cap`/`current limit` on mobile APUs (the normal TDP envelope) and `idle` use a discreet
  tone (`label`), and `power cap` on dGPUs keeps `warn` (yellow).
- On UMA/iGPU architectures the GPU tab separates `Dedicated Usage` (`VRAM` column) and `Shared
  Usage` (`Shared` column) per process when `Non Local Usage == 0 && Local > Dedicated`, keeping
  the exact `Paged` value from `Total Committed - Local Usage`.
- The `standby` segment of the RAM bar is darker in all 5 themes (`default`, `nord`, `gruvbox`,
  `dracula`, `mono`) so the active memory in use stands out.

### Fixed

- SMBIOS Type 17 (`src/collect/memory.rs`): fixed an off-by-one in `FormFactor` (`0x0C` = RIMM,
  `0x0D` = SODIMM, `0x0E` = SRIMM) that showed SODIMM modules as RIMM.
- Dedicated VRAM from PDH on iGPUs/UMA (`src/collect/vram.rs`): `pick_dedicated_map` uses
  `Dedicated Usage` on UMA (where `Local Usage` includes shared RAM) and keeps `Local Usage` on
  dGPUs.
- 3D/Compute engines on AMD GPUs (`src/collect/gpu_engine.rs`, `src/ui/view/gpu_tab.rs`):
  `High Priority 3D` and `High Priority Compute` are recognized as 3D/Compute instead of
  cluttering `other_engine`.

### Tests

- New unit tests for ADLX/ADL2/PnP PCIe, Wi-Fi decoding (`wlanapi`), battery/AC, the dGPU/UMA
  split in `vram`, unified `codec` video + second other engine, the unified VRAM bar on APUs, the
  UMA/VCN GPU tab and the distinct throttle severity (310 library tests: 284 active + 26 ignored;
  15 tests in the examples).

## [1.4.11] - 2026-12-09

### Changed

- The `pt-BR` interface is translated as far as possible: the GPU card (power, fans, throttle,
  slowdown, graphics, video), memory (commit, pagefile, standby, paging in/out), VRAM (shared,
  physical, system, browser), game (GPU busy), GPU tab (engines), Sensors tab (Fan 1, Throttle,
  Slowdown limit) and the disk table header (bar, type, free, act, read, write). Technical terms
  in common use (kernel, frametime, handles, commit in the processes as "Confirm.", driver engine
  names) stay as Windows shows them.
- Label columns (RAM/commit/pagefile, VRAM/shared/phys and the GPU card) take their width from
  the translated text: a longer translation widens the column instead of overlapping the text.
  Checked at 80x24, 120x30 and 160x48; in English the layout is identical to 1.4.10.

### Fixed

- `pt-BR` interface: texts that showed in English ("power", "fans", "throttle", "slowdown",
  "system", "browser", "shared", "standby", the disk header with "free" and "act read write") and
  long sensor names that hid the value on the Sensors tab.

### Tests

- Architecture rules checked by clippy (`clippy.toml`, `disallowed-methods` with the reason in the
  message): localized PDH, Shared Memory outside `shm`, `LoadLibrary*`, direct registry reads,
  `OpenProcess`, `ReadProcessMemory` and `CreateToolhelp32Snapshot`.
- Counting allocator in the tests (`src/alloc_count.rs`): PDH reads, graph drawing, translation
  and the choice of the RTSS game have zero-allocation tests.
- A test that draws the screens in `pt-BR` and fails on a new text without a translation, and a
  test that requires the same length for translations of aligned headers.

## [1.4.10] - 2026-12-04

### Fixed

- `pt-BR` interface: disk models on the Sensors tab (for example, containing words such as `free`
  or `used`) went through the translation table and could have parts of the name translated;
  literal hardware names now sit apart at the tail of the label (`SensorRow::raw_tail`) and
  `text()` / `Ok` values are not translated implicitly, with a dedicated regression test.
- FPS failure count (`Fps::failing_sources`): failures of the ETW session now count with the
  other frame timing sources, and `Catalog` exposes test injections for `rtss.etw` and
  `disk.free`.
- Switching tabs clears the click targets of the previous list at once (`hits.list`), avoiding
  stray clicks after a tab change.

### Changed

- Deeper platform, file and telemetry boundaries (no visual change): `win::session_id` in one
  place; `userfile::CheckedFile` and `userfile::read_file` refuse symlinks/junctions/hardlinks and
  enforce a size limit; `pdh::Query` wraps errors and counter reads; `debug::Logger` and
  `DirectLimit` take `Instant` explicitly.
- Collectors and the RTSS pipe consolidated: CPU topology and affinity unified in
  `CpuTopologyInfo` (`Pin`), `CpuCounter` and the `AmdIo`/`IntelIo` traits for PawnIO;
  `GpuInventory` and unified cycles in `gpu_engine`/`vram`; `PipeServer` wraps the overlapped
  instances of the RTSS pipe, plus `FrameTracker::push_pipe_frame`.
- Install, update and configuration: `install/exe.rs` holds `Mode`, `PendingRestart`,
  `apply_update`, `remove_stale_old`, `stage_protected_new` and `validate_required_modules`;
  `update.rs` serializes the download and write phases through `ApplyPhase` (`Arc<Mutex<_>>` +
  `WritePhaseGuard`); `config::Store` wraps the coalescing asynchronous save, rollback on failure
  and reload by mtime.
- TUI controller and tables: `src/ui/view/controller.rs` extracted (pure events -> `Effect`, run
  by `LoopRuntime`), `TableOps`/`render_table` shared by Processes and GPU, `boxed_subject` for
  titles with literal hardware/game names, and unified helpers in `cpu`/`gpu`/`view`.

### Tests

- New unit tests for `CheckedFile` (junction/hardlink/limit), `debug::Logger` (cooldown and cap),
  AMD/Intel aggregation in PawnIO, the `GpuInventory` reactivation policy, process joins in
  `vram`, SDDL descriptors in `install/acl`, `ApplyHandle` cancellation/wait, the pure UI
  controller and the `pt-BR` literal-name regression.

## [1.4.9] - 2026-12-04

### Added

- Metric catalog (`src/catalog.rs`): one walk per snapshot, with a stable key, label and
  formatter, used by `--check`, `--check --json`, the debug log and the footer failure count.
  `--check --json` gains a `key` field (e.g. `memory.standby`, `disk.3.free`), the same key as in
  `wintop-debug.log`; the `name` field keeps the label.
- `GLOSSARY.md` with the domain terms (snapshot, source, device, metric, key).
- `docs/adr/` with the architecture decisions (ADR 0001: disk lifecycle).
- `scripts/screenshots.ps1`: regenerates the captures in `docs/images/` from the fixed data of the
  interface tests (headless browser at 2× DPI), with nothing from the machine.

### Fixed

- `--check` did not show standby and modified memory (which the interface and the debug log
  already tracked): a failure in them did not show in the diagnosis. Total and in-use memory now
  have lines of their own.
- With two GPUs and the fast and slow thread lists in different orders, the GPU tab and the
  footer joined the data by position (they could show the processes or count the failure of
  another GPU). The join is now always by GPU index, and the disk join always by number and
  model, in a single rule (`State::slow_of`, `State::disk_readings`).
- The neutral state "no volume" (disk without a volume) showed in English in the pt-BR
  interface. A test now reads the sources and fails if a fixed neutral state has no translation.

### Changed

- The Sensors tab and the session minimum/maximum come from one walk (`sensors_tab::walk`) with
  a typed identity (`SensorId`): the session no longer builds text on every collection, and a
  renamed sensor does not silently lose its history. No visible change.
- Interface preferences (interval, theme, pool collapse, game box) in a single value (`Prefs`):
  saving `config.toml`, changing the interval and theme and telling the engine which tab is
  visible follow from comparing before/after each key or click, not from each shortcut. The
  engine view is only sent when it changes (Sensors -> Overview does not resend it).
- Swappable theme colors in a single table (`theme::SLOTS`): the name, field and validation of
  `[colors]` come from it; the test checks that each color is documented in `config.toml`.
- Code review against idiomatic Rust rules (no visible change): reasons for metrics without data
  (`Missing`) in `Cow<'static, str>` (literals without allocating on each collection), minimal
  and documented atomic orderings, a single helper for `u64` buffers seen as bytes (5 fewer
  `unsafe` blocks), SMART access denial recognized by a constant (not by substring), and the
  longest functions split (`--check`, engine threads, updater GET, event loop).
- Dependency cooldown: `cargo update` ignores versions published less than 7 days ago
  (`.cargo/config.toml`).

### Tests

- Property test of the updater's version comparison (offer and downgrade barrier).

## [1.4.8] - 2026-12-01

### Added

- Cross-vendor frame generation through the `Intel-PresentMon` ETW provider
  (`{ECAA4712-4644-442F-B94C-A32F6CF8A499}`): detects real FPS and the effective ratio for **AMD
  FSR Frame Generation**, **Intel XeSS-FG** and **AMD AFMF** (besides DLSS/Reflex), classifying
  each frame (`PresentFrameType`/`FlipFrameType`) with a fallback through `AppSimulationStart`
  that does not double count when Reflex fires at the same time. Validated live on D3D12
  (STALKER 2: DLSS, FSR and XeSS-FG) and Vulkan (Indiana Jones).
- Documentation redone: `README.md` in English + `README.pt-BR.md`, 2× DPI screenshots of the
  four tabs and a new technical set in `docs/` (`benchmarks.md`, `architecture.md`,
  `configuration.md`, `metrics.md` and `divergences.md`).

### Fixed

- Disk table: Storage Space members (`└ dN`) now sit right below the virtual disk, so USB sticks
  (with or without a letter) no longer appear between the virtual disk and its members.
- Security: `curve25519-dalek` updated from `5.0.0` to `5.1.0` (`RUSTSEC-2026-0620`).

## [1.4.7] - 2026-11-28

### Changed

- CI: Inno Setup, when missing from the image, is downloaded at version 6.7.3 with its SHA-256
  and signature checked (`scripts/ensure-inno.ps1`), instead of Chocolatey without a pinned
  version.
- `src/install.rs` split into `src/install/` (ACL, task and shortcut, exe and modules,
  uninstall), with no change in behavior.

### Fixed

- Installer: the "Open wintop" box on the last page gave error 740 ("the requested operation
  requires elevation"), because Inno Setup runs that box as the unelevated user; wintop is now
  opened through the scheduled task, like the Start menu shortcut (no UAC).
- `free` column at 80 columns: free space below 10% replaces the capacity (the orange alert used
  to disappear on a small terminal).
- Uninstall: refused while wintop is open (before removing anything), and the "Installed apps"
  entry is only deleted after the folder is gone; if the folder fails, the uninstall can be run
  again from there.
- Windows critical-error message boxes turned off (`SetErrorMode`): a card removed between two
  reads no longer opens "there is no disk in the drive", which stalled the collection.
- Auto-update: the package is refused with `..` entries, a backslash, `:` or repeated names, and
  with a `wintop.exe` that is not an executable (defense in depth; the zip signature is already
  checked).
- 91 MB of committed memory (instead of ~35 MB) with the window maximized at startup
  (`start_maximized`, the default): the synchronous `ShowWindow` on the conhost window made Windows
  commit ~54 MB in the wintop process. Maximizing now uses `ShowWindowAsync`.

## [1.4.6] - 2026-11-27

### Added

- Installer `wintop-<version>-setup.exe` (Inno Setup, Portuguese and English): installs to
  `C:\Program Files\wintop` through the same hardened `--install`, installs PawnIO when missing
  (official release 2.2.0, SHA-256 checked), offers the RTSS page and opens wintop at the end.
  Built by `package.ps1` and published in the release next to the zip, with a provenance
  attestation.
- `wintop --install` registers wintop in "Installed apps"; uninstalling there (or
  `wintop --uninstall`) removes everything, including the folder when the command runs from it.
- `free` column in the disk table: free space summed over the disk's volumes, in orange (color
  `disk_low`, configurable in `[colors]`) below 10%; also in `--check`.

## [1.4.5] - 2026-11-27

### Added

- Temperature and power of Intel processors through PawnIO (official `IntelMSR` module,
  LGPL-2.1, in `modules/`): package, each core (read with the thread pinned to the core) from
  TjMax, and package power from RAPL. The CPU box shows the package and the hottest core; the
  Sensors tab, every core.
- `graph_symbols` option (`auto`, `braille`, `block`) in `config.toml`.

### Fixed

- Graphs and bars as empty squares on the classic Windows 10 console: the default font
  (Consolas) has no braille and conhost does no font fallback. wintop now checks the font at
  startup; without braille it switches to an installed monospaced font that has it (and restores
  the original on exit) or, if there is none, draws with blocks.
- USB disks (sticks, card readers, USB bridges) without false failures: an unreported media type
  becomes "n/a", the capacity tries the geometry and `READ CAPACITY` when
  `IOCTL_DISK_GET_LENGTH_INFO` is refused (a reader without a card = "empty"), and the
  temperature of a USB disk without SMART becomes "n/a".

### Note

- Auto-update from 1.4.4 or earlier does not copy `IntelMSR.bin` (the module list is that of the
  running version). On Intel CPUs, reinstall from the full zip (`wintop --install`) or extract the
  zip again in the portable folder.

## [1.4.4] - 2026-11-27

### Fixed

- Buffer alignment in Win32/NT calls (`memory`, `instance` and `win`), `Drop` order and safe
  closing of the private single-instance namespace, file-backed sections refused in `SharedView`
  (avoids the SEH fault `EXCEPTION_IN_PAGE_ERROR`), and `catch_unwind` in the ETW and console FFI
  callbacks.
- Security hardening in the installer, the updater and the file readers: safe reading of the
  PawnIO modules (no reparse points, hardlinks or non-local paths), anti-TOCTOU reading of the
  executable itself, `VerifiedZip` requiring the ed25519 check before `unpack`, a downgrade
  barrier and a host allowlist in the updater, environment variables cleared when starting RTSS,
  and `CREATOR OWNER` removed from the scheduled task ACL.
- The `(69%)` of the VRAM bar is no longer cut at the 80×24 minimum terminal; confirmation and
  update dialogs now wrap lines and adjust their height on narrow screens.
- `Esc` at the root level no longer closes wintop by accident (`q` and `Ctrl+C` still quit;
  `Esc` still closes dialogs, the filter and zoom).
- Plain mouse moves (`Moved`) no longer wake the main loop when idle, lowering CPU use; bracketed
  paste turned on, so pasting is only accepted in the filter (`/`).

### Changed

- Performance and concurrency: no more 20 ms polling in the slow collection
  (`WaitForSingleObject`), 1%/0.1% lows in O(n) without allocation in RTSS, O(1) `drain` in ETW,
  one precomputation per frame in the GPU box (`PreparedGpu`), direct drawing of dividers/lines and
  an allocation-free path in `i18n::tr`.
- Usability and accessibility: `Tab`/`Shift+Tab` cycle through the 4 tabs, `End` scrolls to the
  end on Sensors, scrollable help window (`?`), the footer shows `p resume` when paused, a distinct
  track (`⣀`) and inverted selection (`REVERSED`) under `NO_COLOR`/the `mono` theme, and frame
  synchronization (`BeginSynchronizedUpdate`/`EndSynchronizedUpdate`) with the window title
  restored on exit.
- CI and release: `cargo-audit` pinned by version, SHA-256 integrity check before signing and
  publishing, `environment: release` on the publish job and weekly Dependabot for GitHub Actions.

## [1.4.3] - 2026-11-26

### Added

- `f` on the Overview tab hides or shows the game box (FPS and frametime), using the freed area to
  enlarge the CPU/GPU graphs and the disk box; the state is saved as `show_game` in `config.toml`
  and the zoom cycle (`z`) skips the game box while it is hidden.

## [1.4.2] - 2026-11-25

### Changed

- The GPU `clk` line now shows `MHz` next to each counter (`gfx`, `SM`, `mem` and `video`), like
  power and temperature, and `(MHz)` leaves the label.
- The `── memory ──` divider shows only the RAM hardware specifications (without `hw res`, which
  stays in `--check`).
- The CPU box header shows physical cores and threads (`N cores · M threads` /
  `N núcleos · M threads`), and the total duration of the history buffer (`history 16m40s`) moves
  to the footer next to the version and wintop's own usage.

## [1.4.1] - 2026-11-25

### Added

- GPU shared memory (`shared`) split by category (`game`, `app`, `compositor`, `browser`,
  `system`, `kernel`, `free`) through `\GPU Process Memory(*)\Shared Usage` in the same PDH query
  as the VRAM, with a segmented braille bar, its own legend in the GPU box and a
  `GPU N shared by kind` entry in `--check`.

### Changed

- Units in their full form (`B`/`KB`/`MB`/`GB`/`TB` and `GHz`) in the RAM and VRAM legends, the
  disk table and the per-core CPU clock grid (no more `G`/`M`/`K` abbreviations); the GPU clock
  unit moves to the `clk (MHz)` header.
- The VRAM `phys` line sits before `session VRAM` on the same line (`phys ... │ session VRAM
  ...`) to fit the `shared` legend without taking space from the GPU graphs.
- The mirrored network graph goes back to upload (`↑ send`) on top and download (`↓ receive`)
  below, with a stronger download color in the themes.
- Installer (`--install`, `--uninstall` and opening the installed copy) moved from a
  `schtasks.exe` subprocess + temporary XML on disk to the native COM API `ITaskService`.

## [1.4.0] - 2026-11-25

### Added

- Compressed memory shown in the segmented bar and the RAM legend (`compressed`, with the
  estimated original size as `raw`, through `NtQuerySystemInformation` class `109`), with a
  configurable `ram_compressed` color in `[colors]` in the 5 themes.
- RAM hardware specifications in the `── memory ──` divider (generation, speed and occupied slots
  through SMBIOS Type 17, plus memory reserved for hardware), commit peak since boot
  (`boot peak`), real paging to disk (`paging in/out/s`) and a quiet alert for bad pages
  (`bad RAM pages > 0`).
- Current wintop version in the footer (`wintop v1.4.0`) and support for the `NO_COLOR`
  environment variable.

### Changed

- Memory collection moved entirely from PDH to direct `NtQuerySystemInformation` calls (`80`,
  `18` and `2`), plus allocation-free streaming reads in PDH, a cache of network adapter names and
  colors precomputed outside the widget drawing loops.
- Compact GPU box without empty space: `drv` and `VBIOS` leave the Overview (they stay on the
  Sensors tab and in `--check`), `PCIe` sits next to `fans`, the main graph and the engines have
  the same height, and `min · max` is on the same line as the percentage on both CPU and GPU.
- Better visual separation and alignment: vertical dividers between the main graph, the
  cores/engines and the thermometer; subtle baselines in the graphs; right edges aligned between
  the RAM/commit/pagefile and VRAM/shared bars; `scale` on its own line above the mirrored network
  graph; refined semantic color hierarchy on the Overview, the tables and the Sensors tab.
- Internal refactoring: RAII for `SecurityDescriptor`, typed `PdhError`, immutable snapshots with
  `Arc`, a pure UI controller with asynchronous saving of `config.toml`, and the tabs split into
  modules of their own.

### Fixed

- Sensors tab: GPUs matched by their real index (`g.index`) on multi-GPU systems, and consistent
  handling of SMART temperatures when disks change.
- Overview on 80×24 terminals: height priority adjusted to show the first disk instead of hiding
  the whole section; the neutral text of GPUs without NVML is shown at full width below the
  engines instead of wrapping in narrow columns.
- The `fps_over` color of the default theme fixed to `#60A5FA` (matching the FPS header and
  graph), literal hardware/user texts kept untranslated (`raw_text`) and missing `pt-BR`
  translations completed.

## [1.3.2] - 2026-11-24

### Fixed

- CPU: transient errors in PDH differential calculations (`PDH 0x800007D6` /
  `PDH_CALC_NEGATIVE_DENOMINATOR`, `0x800007D7` and `0x800007D8`, which can happen in a single
  collection during clock adjustments or a negative delta) now repeat the last valid reading for
  up to 3 collections in a row (logged in `wintop-debug.log`) instead of flashing a failure and
  clearing the core grid; if only `_Total` comes as `NaN`, the mean of the valid logical
  processors is used.

## [1.3.1] - 2026-11-24

### Changed

- Horizontal bars (`RAM`, `commit`, `pagefile`, `VRAM` and `shared`) moved from solid blocks
  (`■`) to braille (`⡇`/`⣿`, with a dimmed track in `dim`), matching the graphs and the vertical
  thermometers.
- The network box is flipped to show download (`↓ receive`) in the upper half and upload
  (`↑ send`) in the lower half, keeping the same order in the header and the rate line.

## [1.3.0] - 2026-11-24

### Added

- Optional debug mode in `config.toml` (`debug = false` by default, reloaded live): logs to
  `wintop-debug.log` (in the config folder, through `userfile`, rotated at 2 MiB to `.1`) source
  failure and recovery transitions, transient/tolerated errors (SMART refusals within the
  tolerance window, `NaN` from logical processors in PDH, events dropped in ETW), isolated panics
  of collectors/threads and silent config or update failures.
- Vertical temperature thermometer to the right of the CPU (`Tctl`) and GPU (NVML) boxes, with the
  reference limit on top, a vertical braille bar in the theme gradient and the current reading
  below (hidden automatically on narrow terminals or GPUs without NVML).
- RAM of the game in focus highlighted as the `game` category in the segmented bar and the RAM
  legend (as in the VRAM), collected on the slow thread through `SystemProcessInformation` without
  opening the game process.
- Dynamic effective ratio `(Nx)` in frame generation (e.g. `2.5x` with dynamic MFG), from the
  `presented / real` ratio in ETW when it differs from the nominal multiplier.
- Configurable semantic colors in `[colors]` (`accent`, `ok`, `warn`) in all 5 themes (the
  `mono` theme stays gray except for failures) to highlight main values, healthy states
  (`all OK`, `virt enabled`, `throttle none`, `SMART OK`, link connected) and alerts (active
  `throttle`, high temperatures, GPU bound).

### Changed

- The GPU box follows the CPU + memory layout: graph, engines and board data (`clk`, `temp`,
  `fans`, `PCIe`/`drv`/`VBIOS`) are separated from the VRAM section (`VRAM`, legend, `shared`,
  `phys`, `session VRAM`) by a horizontal divider labeled `── vram ──`, and the engine mini graphs
  (`copy`/3D, `encode`, `decode`, `mem act`) follow the width of the CPU cores with the same height
  and spacing (and a subtle baseline at `0%`), in a `56% / 44%` balance between CPU and GPU.
- FPS and frametime graphs keep moving at the UI pace even when idle (no game in focus), drawing a
  dimmed baseline while the previous history scrolls out to the left until `r`.
- The `pagefile` bar follows the `RAM` and `commit` layout, showing `used / total (%)` in bytes.
- The `ram_modified` color adjusted in the colored themes to tell it clearly apart from the
  `game` category in the RAM bar.

### Fixed

- SMART of SATA SSDs (`IOCTL_STORAGE_PREDICT_FAILURE` returning `error 0x1F` /
  `ERROR_GEN_FAILURE` intermittently): temperature and `PredictFailure` read in a single IOCTL
  (no second immediate call), the power state check (`GetDevicePowerState`) extended to SATA SSDs
  in DevSleep/D3, quick retries also for disks that failed at the initial discovery, and a
  fallback through `SMART_RCV_DRIVE_DATA` (`0x07C088`).

## [1.2.1] - 2026-11-22

1.2.0 was not published (the tag exists, without a release): this version includes everything in
it.

### Added

- First start of a copy that is not installed: wintop asks whether to install (a copy in Program
  Files with the no-UAC shortcut, then the installed copy opens) or run portable in the folder,
  with `config.toml` next to the executable. The portable folder can be at the root of a disk or
  USB stick (`D:\wintop`) and have any owner; it still does not follow links.
- Auto-update: at each start, checks the latest release on GitHub (no API, through the
  `releases/latest` redirect, via WinHTTP) and asks whether to update; the zip is only used with a
  valid ed25519 signature (embedded public key) and at the announced version, and only the
  executable and the modules are taken from it (read in memory). After the swap wintop reopens in
  the same console, with the new executable locked and checked until the restart (in the portable
  copy, the folder belongs to the user). `check_updates` option in `config.toml`.
- FPS through ETW (PresentMon's logic, trimmed down): the game's DXGI `Present_Start` with a PID
  filter, exact frametime also for games opened before wintop ("ETW: exact"). The RTSS pipe and
  Shared Memory stay as a fallback (Vulkan, OpenGL, D3D9 or ETW unavailable); RTSS still picks the
  game and gives the API, resolution and GPU time.
- Frame generation (DLSS FG): from the Reflex markers of `PCLStatsTraceLoggingProvider`, the graph
  header shows "FPS 190 · real 47 (4x)" and the real frames appear in a dark tone inside the FPS
  graph. `--check` reports the ETW session and the real FPS.
- `fps_probe --fg N` imitates a game with Nx frame gen (Reflex markers) for the tests.
- Releases with `<zip>.sig` (ed25519 signature made in the workflow, checked before attaching).

### Fixed

- CPU: a logical processor without valid data in a PDH collection dropped out of the list; usage,
  kernel and clock per logical processor ended up with different lengths (flashing failure) and
  the CPU graph grid was recreated, losing the history. It now keeps its position with the last
  valid value.
- Temperature and health of a SATA SSD that refuses the SMART query in power saving: the last good
  value is kept for up to 10 minutes (before, ~30 s) and a refused query does not clear the
  health "OK"; the failure only shows without any good reading in that time.

## [1.1.1] - 2026-11-22

### Changed

- Default theme gradient: #1E1B4B at the bottom, #7E57C2 in the middle, #FF8A65 at the top. Low
  activity in single-line graphs and the table percentages stay readable on the background.
- Game colors in the default theme: FPS #108981, frametime #8386F1, frametime spikes #FF8A65 (new
  color `frametime_spike` in `[colors]`; in the other themes, the failure color).
- FPS graph capped at the refresh rate of the main monitor (read again every 10 s); above it the
  column is #1E1B4B and below 30 FPS, #FF8A65 (colors `fps_over` and `fps_low`).
- The GPU box in the style of the CPU box: value and engine at the top of the graph with the
  minimum and maximum below; beside it, a grid of mini graphs (with the gradient) with 3D, or the
  busiest engine other than 3D and video when 3D is already in the main graph, plus encoder,
  decoder and memory activity; temperature, power and clock with the session maximum next to the
  value, and the VRAM on a "session VRAM" line (like "session RAM").
- The fast thread's `\GPU Engine(*)` query covers every GPU (before, only without NVML), for the
  engine other than 3D and video (~1 ms per collection); new line in `--check`.
- The game box has the same height before and after the first game (the layout does not jump).
- Network: the graphs take the whole height of the box, and a dimmed baseline shows the axis when
  the adapter is idle.

## [1.1.0] - 2026-11-22

### Added

- Several GPUs: `g` switches the GPU of the Overview and GPU tabs; the Sensors tab and `--check`
  show all of them.
- GPUs without NVML (AMD, Intel, or NVIDIA with NVML failing): name, driver, usage, encoder,
  decoder and VRAM through DXGI and the Windows counters (the same calculation as Task Manager);
  the NVML-only fields show on a line with the reason.
- Interface language: `language = "pt-BR"` in `config.toml` (Brazilian Portuguese, with a decimal
  comma); `en-US` stays the default.
- GPU tab with sorting by column (`←`/`→`, `i`) and a filter (`/`), like the Processes tab.
- Screen pause (`p` or Space), with a visible notice; collection goes on.
- On-screen help (`?`), with the keys and the abbreviations.
- Processes tab: a tree of parent and child processes (`e`) and ending the selected process
  (`Del`), with confirmation.
- Mouse: click on tabs, rows and headers (sorts); the wheel scrolls the lists (`mouse` option in
  the config).
- Overview tab: enlarge a box to the whole tab (`z`); the Sensors tab scrolls when it does not
  fit.
- Disks: IOPS, queue and the SMART predicted-failure alert (without waking an idle HDD). Network:
  packet errors.
- CPU: clock per core in the grid, and peak and mean on the speed line.
- Live `config.toml` (changes apply within 2 s, including the list of apps RTSS ignores), a
  frametime alert threshold (`frametime_alert_ms`) and the network unit (`net_unit`).
- `--check`: audit of the folder permissions of RTSS, PawnIO and the installed copy, and `--json`
  output. `--install` updates the installed copy even while wintop is open.
- Classic console maximized at start (`start_maximized`) and a window title; program icon.
- CI: package on every run, weekly long fuzz and snapshots at 120x30.

### Changed

- Processes and GPU tabs: the selection stays on the row (the processes change under it) instead
  of following the process, which made the list jump at each reorder by CPU.
- Single instance in a private Administrators namespace: an unelevated process can no longer stop
  wintop from opening.
- Overview tab: CPU and memory in one block, compact network, graphs with the lavender, violet and
  indigo gradient, and many readability improvements (nothing cut on small terminals; the top bar
  and the footer shrink by priority).
- PDH array reads reuse the buffer between collections (fewer allocations).

## [1.0.0] - 2026-11-21

First version.

### Added

- A terminal interface in the style of btop, with four tabs:
  - **Overview:** CPU usage (total and per core, with the kernel part), processor temperature
    (Tctl and CCD) and power, RAM by composition and committed memory, disks (activity, read and
    write, average response, temperature, Storage Spaces members), network per adapter, GPU
    (busiest engine, temperature, power, clocks, PCIe) and VRAM by category, FPS, frametime and
    lows (1% and 0.1%) of the game in focus, with session minimums and maximums (`r`).
  - **Processes:** a list that opens no process, with sorting, filter and stable selection.
  - **GPU:** engine usage and VRAM per process; GPU runtimes on demand (`Enter`), never in apps
    with the RTSS hook.
  - **Sensors:** every physical reading (temperatures, power, clocks, fans) in one table, with
    minimum and maximum.
- Sources: native Windows APIs (no WMI), NVML for the NVIDIA GPU, PawnIO for the AMD CPU (LGPL
  module in a separate file), RTSS for FPS (exact frametime pipe; approximate mode through Shared
  Memory when the game opened before wintop). Native disk temperature (NVMe) or SMART (SATA),
  without waking an idle HDD.
- Refresh interval adjustable with `+` and `-` (100 ms steps), applied at once.
- `wintop --check`: diagnosis of every metric, without the interface.
- `%APPDATA%\wintop\config.toml`: interval, theme (`t`: default, nord, gruvbox, dracula, mono),
  individual colors, Storage Space collapse, apps that are not games; rewritten keeping the
  comments.
- `wintop --install` / `--uninstall`: a copy in `C:\Program Files\wintop` and a Start menu
  shortcut that opens wintop elevated without the UAC prompt (scheduled task).
- Single instance per session; clean stop with `q`, `Esc`, Ctrl+C, Ctrl+Break or closing the
  window.
- wintop's own usage measured (below 0.1% CPU including the terminal, ~26 MB).

### Security

- Hardened elevated process: DLLs only from System32 (static imports included), except
  `PawnIOLib.dll`, loaded by the absolute path of the PawnIO installation (HKLM); registry paths
  only local and without expansion, Shared Memory read-only and bounded, the RTSS pipe with its own
  DACL and memory caps, user files without following links or redirections, install refused if an
  unelevated user could change the folder.
- Anticheat: no process is opened for reading automatically; GPU runtimes are only read on demand
  (`Enter`), never in processes with the RTSS hook or just started, and denied access shows as
  "protected".
- Parsers of external data covered by fuzzing (millions of inputs, with overflow checks).
