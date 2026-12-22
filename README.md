<div align="center">
  <img src="docs/images/logo.png" alt="wintop logo" width="84" height="84" />
  <h1>wintop</h1>
  <p><strong>A Windows terminal system monitor in Rust that replaces Task Manager and MSI Afterburner graphs in one screen.</strong></p>

  <p>
    <a href="https://github.com/Guilherme-Weber/wintop/releases/latest"><img src="https://img.shields.io/github/v/release/Guilherme-Weber/wintop?style=flat-square" alt="Latest release" /></a>
    <a href="https://github.com/Guilherme-Weber/wintop/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Guilherme-Weber/wintop/ci.yml?branch=main&style=flat-square&label=CI" alt="CI status" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/github/license/Guilherme-Weber/wintop?style=flat-square" alt="MIT license" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D4?style=flat-square" alt="Windows 10/11 x64" />
    <img src="https://img.shields.io/badge/rust-1.100%2B-orange?style=flat-square" alt="Rust 1.100+" />
  </p>

  <p>
    <strong>English</strong> · <a href="README.pt-BR.md">Português (Brasil)</a>
  </p>
</div>

<p align="center">
  <img src="docs/images/overview.png" alt="wintop Overview tab showing CPU, RAM, GPU, VRAM, disks, network, and live ETW game FPS with DLSS 4x frame generation" width="100%" />
</p>

`wintop` puts per-thread CPU graphs, AMD and Intel package temperatures and power, compressed RAM breakdown, per-disk I/O and temperatures (including Windows Storage Spaces), mirrored network traffic with Wi-Fi details, native NVIDIA (NVML) and AMD (ADLX + ADL2) GPU telemetry, unified APU VRAM, laptop battery status, per-process VRAM, and real-time game FPS/frametime with DLSS, FSR, and XeSS Frame Generation into a single 4.12 MiB native executable.

Every metric follows one rule: when running elevated, nothing fails silently. A broken sensor appears in red with its exact error message; expected empty states (such as a spun-down HDD or disconnected NIC) appear in gray.

<details>
<summary><strong>More screenshots: Processes, Process Detail, GPU per-process, Sensors, Events, and Options</strong></summary>

<p><strong>Processes tab:</strong> the Overview CPU + memory box over the table (graphs, per-core grid, clocks, temperatures, power and the full memory breakdown) when the window has at least 37 rows, zero-handle listing via <code>SystemFullProcessInformation</code> (class 148) with <code>User</code>, real <code>Disk</code>, and executable <code>Path</code> columns, process tree (<code>e</code>), live filter (<code>/</code>), process detail modal with live CPU/RAM mini-graphs and on-demand command line (<code>Enter</code>), CPU affinity grid (<code>a</code>) and priority picker (<code>n</code>) for a single process or full subtree, executable's folder in Explorer (<code>o</code>), and termination modal (<code>Del</code>).</p>
<p><img src="docs/images/processes.png" alt="wintop Processes tab" width="100%" /></p>

<p><strong>Process Detail (<code>Enter</code>):</strong> path, user, session, parent, start time, CPU and memory with live mini-graphs, real disk I/O, and the process's TCP and UDP sockets, all without opening the process; the command line is read only when you press <code>c</code>, and never on the running game or an RTSS-hooked app.</p>
<p><img src="docs/images/process-detail.png" alt="wintop Process Detail modal" width="100%" /></p>

<p><strong>GPU tab:</strong> the Overview GPU + VRAM box over the table (usage graph, engines, clocks, temperature and thermal margin, power, fans, PCIe and VRAM by category) when the window has at least 37 rows, per-process local, shared, and paged VRAM, per-engine load, and on-demand runtime detection (<code>Enter</code>, skipped on RTSS-hooked games).</p>
<p><img src="docs/images/gpu.png" alt="wintop GPU tab" width="100%" /></p>

<p><strong>Sensors tab:</strong> session current, min, and max across CPU, all GPUs, and every disk (including SMART status), plus 1-hour over-time graphs for all measured temperatures (<code>z</code> zooms).</p>
<p><img src="docs/images/sensors.png" alt="wintop Sensors tab" width="100%" /></p>

<p><strong>Events tab:</strong> the last 200 transitions of the session (GPU throttling, CPU and GPU temperature alerts, game start and stop, FPS drops, SMART predicted failure, low disk space), filtered by category with <code>←</code>/<code>→</code>; the thresholds are set in the Options menu.</p>
<p><img src="docs/images/events.png" alt="wintop Events tab" width="100%" /></p>

<p><strong>Options menu (<code>F2</code>):</strong> interface, Overview, Processes, alert and update settings, applied at once and saved to <code>config.toml</code> with its comments kept.</p>
<p><img src="docs/images/options.png" alt="wintop Options menu" width="100%" /></p>

</details>

## Why wintop

Monitoring a Windows desktop or gaming rig usually means keeping Task Manager open for WDDM VRAM and disks, MSI Afterburner or HWiNFO for temperatures and frame graphs, and a separate tool for GPU processes. `wintop` consolidates those views with a measured `0.050%` average CPU footprint over 3 hours of continuous use.

| Capability | `wintop` | Task Manager | MSI Afterburner + RTSS | Cross-platform TUIs |
| --- | --- | --- | --- | --- |
| Per-thread CPU graphs + kernel share | Yes | Graph only (no kernel split in grid) | Graph strip | Yes |
| CPU temp & package power (AMD SMN / Intel MSR) | Yes (via PawnIO) | No | Yes (bundled kernel driver) | Partial / WMI |
| RAM breakdown (in use, compressed + raw, modified, standby, SMBIOS) | Yes | Partial (no raw compressed ratio) | Total only | Basic |
| Disk temp (NVMe + SMART) without waking sleeping HDDs | Yes | No | No | Rare |
| Windows Storage Spaces member grouping & max temp | Yes | Virtual disk only | No | No |
| Dedicated + shared VRAM by category (`game`, `app`, `browser`, `compositor`) | Yes | Adapter totals only | Total only | No |
| Per-process VRAM & per-engine GPU % + on-demand runtimes | Yes | Basic columns | No | No |
| Exact FPS, frametime, 1%/0.1% lows, and Frame Gen real FPS (DLSS, FSR, XeSS) | Yes (ETW + RTSS) | No | Yes (with OSD/hooks) | No |

## Measured performance and hardening

Numbers below were measured on an AMD Ryzen 7 5700X3D (16 threads), NVIDIA RTX 5070 Ti, 9 disks, Windows 11 x64 (1000 ms refresh interval). See [docs/benchmarks.md](docs/benchmarks.md) for per-version measurements, per-collector latencies, accuracy checks against synthetic loads, and reproduction commands.

- **CPU overhead:** `0.050%` system CPU average for `wintop.exe` over 3.07 hours of live uptime (`0.075%` `wintop.exe` + `0.296%` `conhost.exe` over a 30 s live sample; `0.06%–0.10%` combined in fullscreen Windows Terminal).
- **Memory footprint:** `12.4 MiB` working set / `38.8 MiB` private commit after 3 hours (`nvml.dll` accounts for ~26 MiB; replacing disk PDH with `IOCTL_DISK_PERFORMANCE` saved ~54 MiB).
- **Anticheat-safe design:** process listing uses a single `NtQuerySystemInformation` call (`SystemFullProcessInformation`, class 148) and per-process TCP/UDP socket inspection uses `GetExtendedTcpTable`/`GetExtendedUdpTable`, both without opening process handles; on-demand GPU runtime inspection and process command-line reads refuse to open the active game or any RTSS-hooked PID. Affinity and priority changes never read process memory (same access as Task Manager), so they also work on games; if an anticheat denies access, the process shows as `protected`. Opening the file location (`o`) takes the executable path from the kernel by PID, without opening the process.
- **Hardened elevated execution:** static and dynamic DLL loading locked to `System32`, ACL-verified `<Program Files>\wintop` install with native COM `ITaskService` no-UAC launch hosting the TUI inside a trimmed, locked-down portable Windows Terminal (no tabs, `Settings.Editor.dll` removed, title-bar Settings menu removed at runtime, URL detection and escape keybindings disabled), anti-symlink/junction user file boundary, and Ed25519-signed in-place updates. Full details in [docs/architecture.md](docs/architecture.md).
- **Verified parsers:** 447 library tests (420 active + 27 ignored: hardware integration tests and the screenshot generator), 15 example tests, and 24 fuzz targets verified at 2,000,000 iterations each with overflow checks enabled (plus a weekly Miri run).

## Installation

### Installer (recommended)

Download `wintop-<version>-setup.exe` from [GitHub Releases](https://github.com/Guilherme-Weber/wintop/releases/latest) and run it. The wizard (English or Portuguese, matching Windows):

1. Installs `wintop` to `C:\Program Files\wintop` and creates a Start menu shortcut that launches elevated without a UAC prompt (via an ACL-checked scheduled task).
2. Installs [PawnIO](https://pawnio.eu) if missing (checked by default; downloads the pinned official release and verifies its SHA-256 before running).
3. Optionally opens the [RTSS](https://www.guru3d.com/download/rtss-rivatuner-statistics-server-download/) download page (unchecked by default; RTSS cannot be redistributed).

Uninstall from **Settings > Apps > Installed apps** or run `wintop --uninstall` (your `config.toml` is preserved). Running a newer installer updates an existing installation in place, even while `wintop` is open.

### Portable ZIP

Download `wintop-<version>-windows-x64.zip` from [GitHub Releases](https://github.com/Guilherme-Weber/wintop/releases/latest), extract it, and run `wintop.exe`. On first launch, `wintop` asks how you want to run it:

- **Install:** copies to `C:\Program Files\wintop`, registers the Apps entry and no-UAC Start menu shortcut, and opens the installed copy (equivalent to `wintop --install`).
- **Portable:** runs from the extracted folder and writes `config.toml` next to `wintop.exe`. Keep the `modules` and `terminal` folders next to the executable.

### Auto-updates and release verification

On startup, `wintop` checks the latest GitHub Release on a background thread (disable with `check_updates = false`). If a newer version exists, pressing `y` downloads the ZIP, verifies its Ed25519 signature (`.zip.sig`) against the public key embedded in the binary, swaps `wintop.exe`, `modules/`, and `terminal/` (when updated), and restarts.

> [!NOTE]
> `wintop.exe` does not have an Authenticode certificate, so Windows SmartScreen may show an unknown publisher warning. Verify any release download before running it:

<details>
<summary><strong>Verify SHA-256 hash and GitHub build attestation</strong></summary>

```powershell
# Compare SHA-256 against the .sha256 file attached to the release
(Get-FileHash wintop-<version>-windows-x64.zip -Algorithm SHA256).Hash

# Verify GitHub Actions build provenance (requires GitHub CLI)
gh attestation verify wintop-<version>-windows-x64.zip -R Guilherme-Weber/wintop
```

The release ZIP is reproducible from source: running `.\scripts\package.ps1` at a release tag produces the same package layout.

</details>

## Requirements and hardware support

| Component | Requirement | Notes |
| --- | --- | --- |
| OS | Windows 10 or 11 (64-bit) | Requires Administrator elevation (`requireAdministrator` manifest). |
| GPU (NVIDIA) | Recent NVIDIA driver (`nvml.dll`) | Full NVML + WDDM PDH metrics (utilization, clocks, power, fans, PCIe, physical + dedicated + shared VRAM). |
| GPU (AMD) | Recent AMD Adrenalin driver (`amdadlx64.dll` + `atiadlxx.dll`) | Native ADLX + ADL2 + PnP + WDDM PDH metrics (utilization, clocks, VCN video clock, temp, power / APU package, fans, PCIe link, throttle reasons, unified APU VRAM and VCN `codec`, and UMA-aware GPU tab). Falls back to DXGI + PDH without ADLX. |
| GPU (Intel / fallback) | WDDM driver (DXGI + PDH) | Name, driver, GPU %, video encode/decode %, dedicated & shared VRAM, and per-process GPU tab. Press `g` to switch GPUs. |
| CPU sensors | [PawnIO](https://pawnio.eu) (`winget install namazso.PawnIO`) | AMD Ryzen (17h–1Ah Tctl + package power; CCD verified on Zen 3 Vermeer; monolithic APU verified on Zen 3+ Rembrandt) and Intel Core/Xeon (package, per-core temps, RAPL power). |
| Game FPS / frametime | [RTSS](https://www.guru3d.com/download/rtss-rivatuner-statistics-server-download/) (optional) | Identifies the foreground game (API, resolution, GPU time) and provides pipe fallback. D3D10–12 frames and real FPS under DLSS, FSR, and XeSS Frame Gen come from Windows ETW. |
| Terminal host | Bundled portable Windows Terminal (`terminal\`) | Shipped inside the installer (~8 MB) and portable ZIP (~11.4 MB) with `.portable` isolation, Cascadia Mono, standard Windows title bar with no tab bar, and locked-down settings (leaving your installed Windows Terminal untouched). CLI commands (`--check`, `--json`) run in any terminal. |

## Usage

### CLI commands

```powershell
wintop                  # Launch the TUI
wintop --check          # Diagnose all metric sources without opening the TUI
wintop --check --json   # Same report as JSON, one entry per metric with a stable key (e.g. memory.standby)
wintop --install        # Install to C:\Program Files\wintop with no-UAC shortcut
wintop --uninstall      # Remove scheduled task, shortcut, Apps entry, and installed copy
wintop --version        # Print version
```

### Essential controls

| Key / input | Action |
| --- | --- |
| `1`–`5` or `Tab` / `Shift+Tab` | Switch tabs: **Overview**, **Processes**, **GPU**, **Sensors**, **Events** |
| `+` / `-` | Adjust refresh interval (100 ms steps, persisted to `config.toml`) |
| `p` or `Space` | Pause / resume screen updates |
| `F2` | Open or close the interactive **Options** menu (also clickable via `[F2 Options]` in the tab bar; changes save to `config.toml`) |
| `z` / `f` / `w` | Overview/Sensors: zoom a panel or temperature graphs / toggle game box / cycle Overview graph time window |
| `r` / `g` | Reset session min/max & temp history / switch active GPU |
| `↑↓` `←→` `i` `/` | Processes & GPU tabs: select row, change sort column, invert order, filter by name or PID |
| `e` / `a` / `n` / `o` / `Del` / `Enter` | Processes: tree view / CPU affinity grid / priority (process or tree) / open file location / end process / process detail panel (TCP/UDP sockets with `r` refresh, on-demand command line `c`); GPU: inspect runtimes on demand |
| Mouse | Click tabs, `[F2 Options]`, rows, and sort headers; scroll lists (`Shift+drag` selects text) |
| `?` / `q` or `Ctrl+C` | Open help overlay / quit |

## Configuration

`wintop` generates a commented `config.toml` on first launch (`%APPDATA%\wintop\config.toml` when installed, or next to `wintop.exe` in portable mode). Edits reload automatically within seconds without restarting:

```toml
interval_ms = 1000         # 100..10000 ms
theme = "default"          # default, nord, gruvbox, dracula, mono (respects NO_COLOR)
language = "en-US"         # en-US or pt-BR
show_game = true           # Overview game box (key: f)
fold_pool = "auto"         # Storage Space members: auto, fold, expand (F2 Options)
graph_symbols = "auto"     # auto (sixel when supported), sixel, braille, block
color_usage_pct = true     # color usage % with graph gradient across all panels
check_updates = true       # Ed25519-verified GitHub Release check
```

See [docs/configuration.md](docs/configuration.md) for all keys, `[rtss] ignored`, `[colors]` hex overrides, and complete keyboard/mouse bindings.

## Documentation

| Document | Contents |
| --- | --- |
| [docs/benchmarks.md](docs/benchmarks.md) | Measured CPU/RAM overhead, per-collector latencies, synthetic load accuracy checks, and fuzz coverage |
| [docs/architecture.md](docs/architecture.md) | Three-thread engine design, ETW/RTSS frame pipeline, anticheat rules, and elevated security model |
| [docs/configuration.md](docs/configuration.md) | Full `config.toml` schema, themes, `[colors]` tokens, CLI options, and keyboard/mouse bindings ([in Portuguese](docs/pt-BR/configuration.md)) |
| [docs/metrics.md](docs/metrics.md) | Closed inventory of every metric, Windows API/register source, neutral states, and hardware verification |
| [docs/divergences.md](docs/divergences.md) | Documented differences vs Task Manager, MSI Afterburner, HWiNFO, and `nvidia-smi` |
| [docs/spikes/](docs/spikes/stage0-feasibility.md) | Historical feasibility records for Stage 0 hardware spikes and DLSS Frame Generation ETW research |
| [docs/adr/](docs/adr/README.md) | Architecture decision records: the context of each decision and when to revisit it |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Setup, checks before each commit, rules for a change, and the release steps |
| [SECURITY.md](SECURITY.md) | Supported versions, threat model scope, and private vulnerability reporting |
| [CHANGELOG.md](CHANGELOG.md) | Full release history ([in Portuguese](CHANGELOG.pt-BR.md)) |

## Building from source

The Rust toolchain version is pinned in [rust-toolchain.toml](rust-toolchain.toml). The full workflow (checks before each commit, regression script, rules for a change) is in [CONTRIBUTING.md](CONTRIBUTING.md).

```powershell
cargo build --release
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

Unit tests run in a regular (unelevated) terminal because the `requireAdministrator` manifest is applied only to the `wintop` binary (`[[bin]] test = false`). The two ACL owner tests in `install::tests`, the single-instance test in `instance::tests` and the standalone hardware spikes in `examples/` require an elevated terminal:

```powershell
cargo run --example spike_pawnio
cargo run --example spike_discos
cargo run --example spike_nvml
cargo run --example spike_rtss 60
```

Packaging, long fuzzing, and soak testing:

```powershell
.\scripts\package.ps1                                                       # Release zip + Inno Setup installer in dist\
$env:WINTOP_FUZZ_ITERS = 2000000; cargo test --profile fuzz --locked fuzz_  # 2M iterations per parser target
.\scripts\soak.ps1 -Hours 8                                                 # Elevated terminal with wintop running
```

## License

`wintop` is distributed under the [MIT License](LICENSE). The signed PawnIO modules (`modules/AMDFamily17.bin` and `modules/IntelMSR.bin`) belong to the PawnIO.Modules project and are distributed as separate files under **LGPL-2.1** alongside their source code (see [modules/README.md](modules/README.md)).
