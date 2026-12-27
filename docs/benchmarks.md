# Benchmarks and verification

This page records `wintop` resource overhead, per-collector latencies, accuracy checks against synthetic loads (`fps_probe`, `carga_conhecida`, `memoria_conhecida`, `escrita_conhecida`), and parser fuzzing (`src/fuzz.rs`). Unverified hardware paths are listed at the end.

## Test environment

Primary development and benchmark system:

| Component | Specification |
| --- | --- |
| CPU | AMD Ryzen 7 5700X3D (8 cores, 16 threads, Zen 3 Vermeer, family 19h model 21h) |
| Motherboard | ASUS TUF GAMING X570-PLUS |
| GPU | NVIDIA GeForce RTX 5070 Ti (driver 621.01, NVML 13.621.01) |
| RAM | 32 GiB DDR4 |
| Storage | 2 NVMe SSDs, 1 SATA SSD, 5 SATA HDDs in 1 Windows Storage Space (9 physical + virtual disks) |
| Network | 2× Intel X540-AT2 10 GbE + onboard Realtek GbE |
| OS | Windows 11 Pro for Workstations (64-bit) |
| Optional components | PawnIO 2.2.0 (`PawnIO.Modules` 0.2.12), RTSS 7.3.7 (Shared Memory v2.21) |

Secondary verification systems:

- **Intel / Windows 10 (v1.4.5+):** Intel Xeon E5-2670 v3 (Haswell-EP) with NVIDIA RTX 3060 on Windows 10 (classic `conhost` with Consolas font).
- **AMD APU / laptop (v1.5.0+):** Lenovo laptop with AMD Ryzen 7 7735HS (Zen 3+ Rembrandt-R monolithic APU, family 19h model 44h), AMD Radeon 680M iGPU (ADLX + ADL2 + PnP PCIe Gen4 x16, 1 GB carveout + 7.4 GB shared), 16 GiB DDR5-4800 SODIMM, SKHynix 512 GB NVMe, MediaTek RZ616 Wi-Fi 6E, and battery on Windows 11 (`4.5 ms` fast collection, `12.0 MiB` private WS).

## Runtime overhead

`wintop` targets under 1% total system CPU (internal budget: under 0.3% CPU) and stays below the Task Manager + MSI Afterburner ceiling measured on the same machine, including its terminal host process (`WindowsTerminal.exe` + `OpenConsole.exe`, or `conhost.exe` on pre-1.8 baselines).

### Performance ceiling and terminal host comparison (2026-12-13, ADR 0009)

Measured on the Ryzen 7 5700X3D + RTX 5070 Ti host (60 s after 15 s warm-up, `%` of all 16 logical processors; RTSS sits in both configurations and is counted separately):

| Scenario | CPU (total) | Private memory | Working set | Notes |
| --- | --- | --- | --- | --- |
| **Ceiling:** Task Manager (`0.51%`) + MSI Afterburner (`0.12%`) | **0.62%** | **133.6 MB** | 219 MB | What `wintop` replaces |
| `wintop` 1.7.2 in classic `conhost` (`0.03%` + `0.18%`) | 0.21% | 41.9 MB | 74 MB | Ignores DEC mode 2026 (`?2026;0$y`) |
| `wintop` in installed Windows Terminal (`0.03%` + `0.02%` + `0.01%`) | 0.05% | 117.9 MB | 174 MB | `showTabsInTitlebar` is global |
| **`wintop` in portable Windows Terminal 1.25.3131.0** (`0.03%` + `0.01%` + `0.01%`) | **0.05%** | **121.3 MB** | 187 MB | DEC 2026 supported; isolated `settings.json` |

### Live measurement on v1.4.7 (2026-12-01)

Measured against the installed `C:\Program Files\wintop\wintop.exe` (v1.4.7, 3.27 MiB release binary) launched via the no-UAC Start menu shortcut (`conhost.exe`, maximized, 1000 ms refresh interval) after 3.07 hours of continuous uptime:

| Metric | `wintop.exe` | `conhost.exe` (host) | Combined |
| --- | --- | --- | --- |
| CPU average over 3.07 h uptime | 0.050% | — | — |
| CPU over a 30 s live window | 0.075% | 0.296% | 0.371% |
| Working set | 12.4 MiB | 10.2 MiB | 22.6 MiB |
| Private commit | 38.8 MiB | 4.6 MiB | 43.4 MiB |
| Handles | 371 | — | — |
| Threads | 8 | — | — |

### Fullscreen Windows Terminal and gaming load measurements

Earlier controlled measurements across versions on the same Ryzen 7 5700X3D + RTX 5070 Ti host:

| Scenario | Version | CPU (`wintop` + terminal host) | Private working set | Notes |
| --- | --- | --- | --- | --- |
| Fullscreen 2560×1440 (Windows Terminal, Overview idle) | v1.0 / v1.1 | 0.06% – 0.10% | 25.7 – 27.0 MiB | 1000 ms interval |
| Active 120 FPS D3D11 load with ETW DXGI + Reflex PCL markers | v1.2.0 | 0.081% (`wintop` only) | ~26 MiB | Up from 0.039% without ETW |
| 2-minute soak sample (`scripts/soak.ps1`, `conhost`) | v1.0 | 0.06% – 0.08% | ~26 MiB WS / 34 MiB commit | Zero handle or memory growth |
| Dependency-update A/B against v1.6.0 (default `conhost` window, Overview idle, 2 × 90 s each, portable copies) | v1.6.1 | 0.039% (`wintop` only), 0.38% with `conhost` | 37.8 MiB (54.0 MiB WS) | v1.6.0 on the same run: 0.037%, 0.39%, 37.5 MiB (54.1 MiB WS); same 404 handles |
| Release regression against v1.6.3 (`scripts/regression.ps1`, default `conhost` window, Overview idle, 60 s after a 15 s warm-up, portable copies) | v1.7.0 | 0.202% with `conhost` | 36.7 MiB | v1.6.3 on the same run: 0.267%, 36.8 MiB; only difference in `--check`: the new `gpu.0.temp_margin` |
| Release regression against v1.7.0 (`scripts/regression.ps1`, default `conhost` window, Overview idle, 60 s after a 15 s warm-up, portable copies; measured after the release, with the installed copy closed) | v1.7.1 | 0.057% with `conhost` | 35.8 MiB | v1.7.0 on the same run: 0.101%, 35.5 MiB; `--check` identical |
| Release regression against v1.7.1 (`scripts/regression.ps1`, default `conhost` window, Overview idle, 60 s after a 15 s warm-up, portable copies) | v1.7.2 | 0.072% with `conhost` | 35.3 MiB | v1.7.1 on the same run: 0.083%, 35.2 MiB; `--check` identical |
| Release regression against v1.7.2 (`scripts/regression.ps1`, portable Windows Terminal vs `conhost`, Overview idle, 60 s after a 15 s warm-up, portable copies) | v1.8.0 | 0.063% with `WT+OpenConsole` | 35.4 MiB (`118.7 MiB` +host) | v1.7.2 on the same run (`conhost`): 0.114%, 35.2 MiB (`39.1 MiB` +host); `--check` identical |
| Release regression against v1.9.1 (`scripts/regression.ps1`, portable Windows Terminal vs `conhost`, Overview idle, 60 s after a 15 s warm-up, portable copies) | v1.9.2 | 0.042% with `WT+OpenConsole` | 35.6 MiB (`132.2 MiB` +host) | v1.9.1 on the same run (`conhost`): 0.072%, 35.5 MiB (`39.8 MiB` +host); `--check` identical |
| Release regression against v1.9.2 (`scripts/regression.ps1 -RestartInstalled`, both builds in the same portable Windows Terminal, Overview idle, 60 s after a 15 s warm-up, portable copies) | v1.10.0 | 0.041% with `WT+OpenConsole` | 35.6 MiB (`133.0 MiB` +host) | v1.9.2 on the same run and host: 0.065%, 35.4 MiB (`132.5 MiB` +host); `--check` identical |
| Release regression against v1.10.0 (`scripts/regression.ps1 -RestartInstalled`, both builds in the same portable Windows Terminal, Overview idle, 60 s after a 15 s warm-up, portable copies) | v1.11.0 | 0.065% with `WT+OpenConsole` | 35.5 MiB (`132.7 MiB` +host) | v1.10.0 on the same run and host: 0.052%, 35.3 MiB (`132.4 MiB` +host); `--check` identical; the difference is within run-to-run noise (v1.10.0 itself measured 0.041% to 0.065%) |
| Release regression against v1.11.0 (`scripts/regression.ps1 -RestartInstalled`, both builds in the same portable Windows Terminal, Overview idle, 60 s after a 15 s warm-up, portable copies) | v1.11.1 | 0.037% with `WT+OpenConsole` | 35.9 MiB (`133.0 MiB` +host) | v1.11.0 on the same run and host: 0.068%, 35.7 MiB (`133.2 MiB` +host); `--check` identical |
| Release regression against v1.11.1 (`scripts/regression.ps1 -RestartInstalled`, both builds in the same portable Windows Terminal, Overview idle, 60 s after a 15 s warm-up, portable copies) | v1.11.2 | 0.062% with `WT+OpenConsole` | 35.7 MiB (`132.5 MiB` +host) | v1.11.1 on the same run and host: 0.049%, 35.0 MiB (`131.7 MiB` +host); `--check` identical. An earlier run on the same code measured the reverse (0.062% vs 0.085% for v1.11.1): both are within run-to-run noise. The in-process budget test (`orcamento_de_consumo`) averaged 0.039% |
| Release regression against v1.11.2 (`scripts/regression.ps1 -RestartInstalled`, both builds in the same portable Windows Terminal, maximized, 3 alternating rounds of 45 s after a 15 s warm-up, cycle counters, portable copies) | v1.12.0 | Overview 0.115%, minimized 0.029%, with `WT+OpenConsole` | 37.1 MiB (`217.1 MiB` +host) | v1.11.2 on the same run and host: 0.162% and 0.039%, 37.0 MiB (`215.0 MiB` +host); `--check` identical. The memory with the host is not comparable with the rows above: those used a small window. Other work loaded the machine from 07:30, during the last of the three rounds; the first two alone give -34% and -32% |
| Release regression against v1.12.0 (same script and method) | v1.12.1 | Overview 0.109%, minimized 0.028%, with `WT+OpenConsole` | 36.6 MiB (`221.2 MiB` +host) | v1.12.0 on the same run and host: 0.121% and 0.029%, 36.5 MiB (`220.7 MiB` +host); `--check` identical. The Overview difference is within the noise of the run (20%): no change is claimed. `compact.exe` jobs limited by the hard disks ran during the measurement |
| Release regression against v1.12.1 (same script and method) | v1.12.2 | Overview 0.111%, minimized 0.026%, with `WT+OpenConsole` | 36.9 MiB (`218.6 MiB` +host) | v1.12.1 on the same run and host: 0.117% and 0.026%, 36.8 MiB (`219.2 MiB` +host). The CPU differences are within the noise of the run (17% and 5%): no change is claimed. `--check` differs only by the fix: the six pool members gain their Storage Space and the two virtual disks a temperature |
| Release regression against v1.12.2 (same script and method) | v1.12.3 | Overview 0.184%, minimized 0.026%, with `WT+OpenConsole` | 36.9 MiB (`218.8 MiB` +host) | v1.12.2 on the same run and host: 0.178% and 0.024%, 37.4 MiB (`219.6 MiB` +host). The machine was busy (about 20% CPU from other programs) and the CPU differences are within the noise of the run (23% and 10%): no change is claimed. `--check` is identical. The run came before the last dependency update of the release (`block-buffer` 0.12.3, used by the update signature check, and `cc` 1.15.0, not part of the Windows build), so the published build itself was not measured |

### v1.11.1 vs v1.11.2, maximized (2026-12-21)

The regression rows above use a small window and one round per version, which cannot resolve a change of a few hundredths of a percent. This comparison ran the two release zips in turns in the same portable Windows Terminal, maximized at 1920×1080 with every Processes column on, 45 s per scenario, and read the CPU from the process cycle counters. CPU is `wintop` + `WindowsTerminal` + `OpenConsole` as a share of all 16 threads, averaged over 4 pairs:

| Scenario | v1.11.1 | v1.11.2 | Change | Lowest to highest pair |
| --- | --- | --- | --- | --- |
| Overview, 1 s interval | 0.190% | 0.161% | -15% | -23% to -3% |
| Minimized | 0.212% | 0.039% | -81% | -82% to -81% |
| Processes tab | 0.157% | 0.128% | -19% | -32% to -1% |
| Overview again after Processes | 0.235% | 0.171% | -27% | -32% to -22% |
| `fps_probe` at 240 FPS with 4x frame-generation markers | 0.353% | 0.284% | -20% | -21% to -18% |
| Overview, 100 ms interval | 2.215% | 1.743% | -21% | -28% to -12% |

Memory barely changed: `wintop`'s private memory fell by 0.3 to 1.1 MiB (37 to 40 MiB in total). Two more pairs were left out: the window may have been hidden on another virtual desktop during the first, and other work loaded the machine during the second. With them the changes are -10% (Overview, one pair 9% higher) to -81%. A real game with frame generation was not measured.

`scripts/regression.ps1` measures this way since then: alternating rounds, maximized and minimized, cycle counters, limits relative to the baseline, and extra rounds while the noise leaves the result undecided. Up to v1.12.3 a result counted as undecided only when the noise itself was above the CPU limit (25%); since then, whenever the measured rise is closer to the limit than the noise. By that rule the Overview result of v1.12.3 (+3% with 23% of noise) would have asked for more rounds.

### Partial image updates and idle work, v1.12.0 (2026-12-22)

Same method (portable Windows Terminal maximized at 1920×1080, 45 s per scenario, cycle counters, alternating order), `main` at `edf92b2` against the build with partial Sixel updates, with every graph already full of history. CPU is `wintop` + `WindowsTerminal` + `OpenConsole` as a share of all 16 threads, median of 4 pairs (2 pairs of 40 s at 100 ms):

| Scenario | Before | After | Change | Lowest to highest pair |
| --- | --- | --- | --- | --- |
| Overview, 1 s interval | 0.165% | 0.130% | -21% | -23% to -20% |
| Processes tab | 0.143% | 0.127% | -11% | -14% to -8% |
| Minimized on the Overview | 0.051% | 0.031% | -39% | -40% to -39% |
| Minimized on the Processes tab | 0.044% | 0.024% | -45% | -46% to -44% |
| Overview, 100 ms interval | 1.639% | 1.296% | -21% | -21% to -21% |

Memory did not change beyond noise with the window open; minimized, `wintop`'s private working set is 2.3 MiB smaller (29.7 against 32.0 MiB).

What the profiles (40 s WPR traces) and side tests showed:

- **Terminal renderer:** the default Direct3D 11 backend is the cheapest. On the Overview, `rendering.graphicsAPI: direct2d` cost 10% more in total and `rendering.software: true` 76% more, for 0 to 4 MiB less working set, so the shipped settings stay as they are.
- **Outside `wintop`'s control:** two NVIDIA driver threads inside Windows Terminal wake about 60 times a second each, minimized or not: about 0.016% of the machine, about 40% of the profiled time that is left while minimized.
- **Network columns:** with 1.2 GB/s of loopback TCP in 64 KiB writes, `wintop` alone used 0.063% with the `Net in` / `Net out` columns and 0.046% without them; idle, 0.044% and 0.043%. One run of 25 s each; not measured with a network card at 10 Gbps, nor what the events cost in the kernel.

### What the Sixel graphs cost (2026-12-22)

Maximized at 1920×1080, 1 s interval, graphs full of history, 40 s per sample, `wintop` + `WindowsTerminal` + `OpenConsole`. Other work loaded the machine during part of the series, so the CPU columns keep only the two samples per setup taken below 14% total CPU; Processes with Sixel has one. Memory did not depend on the load:

| Drawing | Overview CPU | Processes CPU | Private memory (commit), Overview | Private working set, Overview |
| --- | --- | --- | --- | --- |
| Sixel, Direct3D (default) | 0.158% – 0.163% | 0.125% | 220 MB | 106 MB |
| Sixel, `rendering.graphicsAPI: direct2d` | 0.174% – 0.176% | 0.147% – 0.154% | 174 MB | 106 MB |
| `graph_symbols = "braille"` | 0.052% – 0.054% | 0.072% – 0.077% | 122 MB | 59 MB |

- **Where it goes:** the terminal keeps every row an image touches as 32-bit pixels, at a fixed 10×20 pixels per cell, from the first to the last column with an image. It does so three times: in `OpenConsole`, in the text buffer and in the renderer's copy. The rest is Direct3D textures and the graphics driver's reserve, which is committed but mostly not resident. A bare maximized terminal commits 84 MB.
- **It does not grow:** 238 MB right after start, 216 MB three minutes later.
- **A small window is cheap:** 132 MB at 120×30, which is why the older rows above, measured that way, stay near the ceiling.
- **Sending only the painted rows of each graph** saved at most 22 MB of commit and 15 MB of working set in a throwaway build with almost empty graphs, and less as peaks fill them. Combined with Direct2D and without the temperature bars it still held 161 MB. Not adopted.

### Memory footprint breakdown

Most of the memory used by `wintop` comes from loaded Windows and vendor libraries rather than application state:

- **`nvml.dll` overhead:** loading NVIDIA's NVML library accounts for ~26 MiB of working set.
- **Disk PDH removal (~54 MiB saved):** replacing the `\PhysicalDisk` PDH provider with direct `IOCTL_DISK_PERFORMANCE` calls dropped private memory from ~81 MiB to ~26.6 MiB while matching PDH readings within 0.03%.
- **Maximized `conhost` commit fix (~54 MiB saved in v1.4.7):** switching the startup maximize call from synchronous `ShowWindow` to `ShowWindowAsync` reduced maximized private commit from ~91 MiB to ~35–39 MiB.

### Reproducing the overhead measurement

Run `scripts/soak.ps1` from an elevated PowerShell prompt while `wintop` is open:

```powershell
.\scripts\soak.ps1 -Hours 1 -IntervalSec 30 -WarmupMin 5
```

The script writes a CSV with `wintop` CPU, console host CPU, private commit, working set, handles, and threads, then checks linear regression slopes against failure thresholds (private memory slope `< 1 MB/h`, handle slope `< 20/h`, combined CPU `< 1%`).

## Collector latency and thread budget

Slow or blocking hardware calls run on a dedicated slow thread so the 1000 ms fast loop and the 250 ms frame-timing loop never stall.

| Subsystem | Data source | Measured latency | Thread | Interval |
| --- | --- | --- | --- | --- |
| CPU sensors (AMD) | PawnIO `AMDFamily17` (Tctl + 2 CCD + RAPL MSR) | 107 – 305 µs | Fast | 1 s (adjustable) |
| GPU core metrics | NVML (30 queries minus PCIe TX/RX) | 0 – 1.6 ms | Fast | 1 s (adjustable) |
| GPU engine utilization | PDH `\GPU Engine(*)` (~540 instances) | ~1.0 ms | Fast | 1 s (adjustable) |
| GPU per-process engines | PDH `\GPU Engine(*)` (~800 instances) | ~2.4 ms | Slow (only when GPU tab is open) | ≥ 2 s |
| GPU PCIe TX/RX | NVML `pcie_throughput` | ~23 ms each (~46 ms total) | Slow | ≥ 2 s |
| NVMe disk temperature | `StorageDeviceTemperatureProperty` (IOCTL) | 0.3 – 5 ms | Slow | 10 s |
| SATA disk temperature | SMART `IOCTL_STORAGE_PREDICT_FAILURE` | 2 – 156 ms per drive | Slow | 60 s (skipped if HDD is asleep) |
| Startup NVML init | `nvml.dll` initialization | ~17 ms | Startup | Once |
| PawnIO module load | `AMDFamily17.bin` load | ~1.5 ms | Startup | Once |

## Accuracy validation

Every metric is checked against known synthetic loads or reference tools.

| Metric | Reference or known load | Measured result | Status |
| --- | --- | --- | --- |
| CPU utilization (single-core load) | 1 pinned busy logical processor on 16-thread CPU (`carga_conhecida`, expected 6.25%) | 6.25% | Exact match |
| CPU utilization (system idle / load) | Windows Task Manager via UI Automation (20 s averages) | 10.4% vs 11.0% (idle), 17.1% vs 20.2% (load) | Matches `% Processor Time` |
| Process private working set | Known +512 MiB allocation (`memoria_conhecida`) | +512 MiB | Exact match |
| Own CPU and RAM reporting | Windows performance counters over 120 s | 0.015% vs 0.014% CPU; 25.8 MiB vs 25.8 MiB WS | Matches within 0.001% |
| Disk write throughput | Known 64 MiB unbuffered write (`escrita_conhecida`) | 64.0 MiB | Exact match |
| Disk active time | `IOCTL_DISK_PERFORMANCE` vs PDH `\PhysicalDisk` (with `winsat` load) | `< 0.03%` difference | Equivalent to PDH |
| AMD CPU temperature (Tctl) | MSI Afterburner on Ryzen 7 5700X3D | 53.6–54.1 °C vs 53.6–54.2 °C; 58.8–60.0 °C vs 58.9–60.0 °C | Within ±0.2 °C |
| Intel CPU temperature (Package & cores) | Xeon E5-2670 v3 on Windows 10 (`IntelMSR`) | Validated against HWiNFO/hardware | Verified in v1.4.5 |
| Disk temperatures (NVMe and SATA) | PowerShell `Get-StorageReliabilityCounter` across 8 physical drives | Within ≤ 1 °C on all drives | Matches |
| USB flash drive capacity fallbacks | 3 real USB drives (`SMI USB DISK` 234.4 GiB, `Kingston DataTraveler 3.0` 28.8 GiB, `SanDisk Cruzer Blade` 14.9 GiB) via `capacidade_pelas_reservas` | Exact byte match across `LENGTH_INFO`, `GEOMETRY_EX`, and `READ_CAPACITY`; `wintop --check` 0 failures | Verified in v1.4.8 |
| HDD real spin-down protection | Seagate `ST3500418AS` (SATA HDD, Storage Space member) in real sleep (`GetDevicePowerState` = `FALSE`), 3 consecutive `wintop --check` runs + wake transition | Remained `awake=False` across all 3 runs (`asleep` neutral for capacity, pool layout, and temp; 0 failures); resumed `465.8 GB`, `36 °C (SMART 194)`, `OK` after wake | Verified live in v1.4.8 |
| GPU without NVML (DXGI + PDH) | RTX 5070 Ti with NVML forced to fail vs NVML | VRAM identical; GPU % within 2 pts under load, 6 pts idle (Copy spikes) | Verified via `sem_nvml_bate_com_o_nvml` |
| VRAM per process | `fps_probe` allocating 256 MiB D3D11 textures | 270 MiB local VRAM reported | Matches allocation + runtime overhead |
| FPS and 1% / 0.1% lows (ETW) | `fps_probe` D3D11 (expected 92.59 FPS, 50 ms stutters -> 20.00 FPS lows) | 92.75 FPS (ETW exact), 92.62 FPS (pipe); 1% low 19.96, 0.1% low 19.90 | Within 0.2% |
| Freeze detection | `fps_probe` 1.5 s stall | FPS drops within 250 ms ticks (68 → 46 → 20), then reports no frames | Verified |
| DLSS Multi-Frame Generation (4x) | Zenless Zone Zero (D3D12, Reflex, MFG 4x) and `fps_probe --fg 4` | ZZZ: ~190 presented vs ~47 real (4x); probe: 92.10 vs 92.59 total, 22.91 vs 23.15 real, 4x | Exact multiplier and real FPS |
| AMD FSR Frame Interpolation and Intel XeSS-FG | S.T.A.L.K.E.R. 2 (D3D12, 60 s per mode) via `Intel-PresentMon` ETW; Indiana Jones (Vulkan) live check | FSR FG: 7,108 DXGI presents vs 3,557 `AppSimStart` (2.00×); XeSS-FG: 2,916 `Orig` + 2,917 `XeFG` = 5,833 presents (2.00×); Vulkan FG confirmed live | Verified live in v1.4.8 |

### Reproducing accuracy and hardware tests

Unit, parser, snapshot, and default fuzz tests run without elevation:

```powershell
cargo test --locked
```

> [!NOTE]
> Two `install::tests::troca_do_exe_*` unit tests set the `Administrators` SID as file owner and require an elevated terminal (or an elevated CI runner) to pass.

To run the end-to-end synthetic load and hardware validation suites from an elevated terminal (with RTSS open for `probe_*`):

```powershell
# Compile the synthetic D3D11 frame generator
cargo build --release --example fps_probe

# End-to-end FPS, lows, freeze, frame gen, and VRAM tests
cargo test --release probe_ -- --ignored --test-threads=1 --nocapture

# Known CPU, memory, and unbuffered disk write loads
cargo test --release -- --ignored --test-threads=1 --nocapture carga_conhecida memoria_conhecida escrita_conhecida
```

## Automated test and fuzz coverage

Counts verified at v1.12.3:

- **Library tests (`cargo test --lib -- --list`):** 472 total (443 active unit/snapshot/fuzz/property tests + 29 `#[ignore]`: 28 hardware and live integration tests and the documentation screenshot generator).
- **Zero-allocation checks (`src/alloc_count.rs`):** a counting global allocator in the test build asserts that PDH array reads, braille graph rendering, `pt-BR` translation lookups, clean ASCII string sanitization (`win::printable_cow`/`sanitize_string`), `fmt::bytes` (single allocation), table filtering (`table::NameFilter`), hidden-tab sensor walks (`sensors_tab::walk_numeric`), footer failure scans (`catalog::failing_sources`), ETW event classification, RTSS game selection, and the RTSS pipe zero-copy fast path stay within their allocation budgets.
- **Architecture lints (`clippy.toml`):** `disallowed-methods` blocks localized PDH counters, Shared Memory mapping outside `shm`, `LoadLibrary*`, raw registry reads, `OpenProcess`, `ReadProcessMemory`, and `CreateToolhelp32Snapshot`; each allowed call site carries `#[expect(..., reason)]`.
- **Example parser tests (`cargo test --examples --locked -- --list`):** 15 active unit tests.
- **Zero-dependency fuzzer (`src/fuzz.rs`):** 25 `fuzz_*` targets covering `config.toml`, terminal capability replies, the Sixel encoder, hex colors, Windows path checks, NT-to-DOS process image paths, process command line buffers, PDH instance strings, RTSS Shared Memory v2 layouts and the frametime pipe, 1%/0.1% low calculations, ETW TraceLogging payloads, SMART buffers, SMBIOS Type 17 tables, pagefile lists, process lists (classes 5 and 148), TCP/UDP owner-PID socket tables, Kernel-Network ETW events, unified CPU topology and affinity pins, disk layouts and activity, VRAM breakdowns, signed update ZIP structures, and updater version ordering.
  - Default test suite and CI run: 20,000 iterations per target.
  - Long fuzz run (`[profile.fuzz]`, release optimization with `overflow-checks = true` and `debug-assertions = true`): 2,000,000 iterations per target (all 25) completed in ~105 s with zero panics or invariant violations.
  - Weekly Miri run (`miri.yml`, pinned nightly): the same targets and a direct test of `win::u64_bytes` under Miri, 100 iterations per target, checking every read for out-of-bounds access, misalignment, uninitialized bytes and aliasing.

Reproduce the long fuzz campaign:

```powershell
$env:WINTOP_FUZZ_ITERS = 2000000
cargo test --profile fuzz --locked fuzz_
```

## Unverified hardware and known gaps

To keep claims accurate, these paths are implemented and unit-tested against specifications and binary fixtures, but have not yet been tested on the physical hardware listed:

- **Physical Intel GPUs and discrete AMD GPUs:** AMD telemetry (ADLX + ADL2 + PnP PCIe + WDDM UMA/VCN) is verified on a physical Radeon 680M iGPU (v1.5.0); discrete AMD GPUs (multi-fan, memory activity) and physical Intel GPUs (DXGI + PDH fallback) remain unverified on physical silicon.
- **AMD Zen 2, Zen 4, and Zen 5 CCD offsets:** Tctl and package power work across families 17h–1Ah, while per-CCD temperatures remain neutral until verified on physical silicon for each family.
- **Legacy AMD FSR 3.0/3.1 Frame Generation without `Intel-PresentMon` or Reflex:** titles that emit neither `Intel-PresentMon` (`{ECAA4712-4644-442F-B94C-A32F6CF8A499}`) nor NVIDIA Reflex `PCL` markers report presented FPS only.
