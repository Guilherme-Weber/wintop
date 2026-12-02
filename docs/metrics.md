# Metrics inventory

This is the complete list of metrics collected and displayed by `wintop`.

**Zero silent gaps rule:** when running elevated, every metric in this table must produce a value. A missing metric is rendered in red with its failure cause. Only the explicitly listed neutral states may appear without a numeric value, and they always show the state label in gray.

- **Elev. (`A`):** requires administrator privileges (`wintop.exe` always runs elevated).
- **Session extremes:** every time-series metric tracks session minimum and maximum (reset with `r`).
- **Hot-plug USB drives:** detected within 30 s; `wintop` never holds an open handle to USB volumes so safe ejection works normally.
- **UI language:** `en-US` by default (dot decimal), with `pt-BR` available via `language = "pt-BR"` in `config.toml`. Neutral state labels below use the default English UI strings.

## CPU

| Metric | Source | Elev. | Neutral state | Verification |
| --- | --- | --- | --- | --- |
| Processor brand string | CPUID leaves `0x80000002`–`0x80000004` (if extended max leaf allows) | | | Verified (AMD Zen 3, Intel Haswell-EP) |
| Total utilization (%) | PDH `\Processor Information(_Total)\% Processor Time` (busy time without turbo scaling, matching modern Task Manager), clamped 0–100 | | | Matches Task Manager |
| Per-logical-processor utilization | PDH `\Processor Information(*)\% Processor Time` (grid sized to actual logical count) | | | Verified (`carga_conhecida`) |
| Kernel share (%) | `GetSystemTimes` system-wide: `(kernel - idle) / (kernel + user)` (`KernelTime` includes `IdleTime`) | | | Verified |
| Current average frequency | PDH `% Processor Performance` (`_Total`) × base frequency | | | Verified |
| Per-logical and peak frequency | PDH `\Processor Information(*)\% Processor Performance` × base frequency; peak = max across logicals | | | Verified |
| Base frequency | `CallNtPowerInformation(ProcessorInformation)` | | | Verified |
| Sockets, cores, logicals, L1/L2/L3 | `GetLogicalProcessorInformationEx` | | | Verified |
| Virtualization status | `IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED)` | | | Verified |
| Processes, threads, handles | `GetPerformanceInfo` | | | Verified |
| System uptime | `GetTickCount64` | | | Verified |
| AMD Tctl temperature | PawnIO + `AMDFamily17`, SMN `0x59800` (bit 19 = −49 °C offset), `Global\Access_PCI` mutex | A | `unsupported CPU` (AMD outside 17h–1Ah or unknown vendor) | Within ±0.2 °C of MSI Afterburner (Zen 3) |
| AMD per-CCD temperature | SMN offset table by family/model; Zen 3 Vermeer (19h, 20h–2Fh): `0x59954 + 4·n`, bit 11 = valid | A | `not validated on this CPU family` | Verified on Ryzen 7 5700X3D |
| AMD package power (W) | MSR `0xC001029B` (32-bit wrapping energy counter) × unit from `0xC0010299` | A | `unsupported CPU` | Verified on Ryzen 7 5700X3D |
| Intel package temperature | PawnIO + `IntelMSR`: `IA32_PACKAGE_THERM_STATUS` (`0x1B1`, bits 22:16 below TjMax), thread pinned to a logical core per package; falls back to hottest core if CPUID leaf 6 bit 6 is clear | A | `CPU has no digital thermal sensor` (CPUID 6 bit 0) | Verified on Xeon E5-2670 v3 (v1.4.5) |
| Intel per-core temperature | `IA32_THERM_STATUS` (`0x19C`, bit 31 = valid) with thread pinned to first logical of each core (`SetThreadGroupAffinity`); TjMax from `MSR_TEMPERATURE_TARGET` (`0x1A2`, bits 23:16; 0 = 100 °C). CPU box shows hottest core; Sensors tab shows all cores | A | | Verified on Xeon E5-2670 v3 (v1.4.5) |
| Intel package power (W) | RAPL: `MSR_PKG_ENERGY_STATUS` (`0x611`, 32-bit wrapping) × unit from `MSR_RAPL_POWER_UNIT` (`0x606`, bits 12:8), summed across packages | A | | Verified on Xeon E5-2670 v3 (v1.4.5) |

### CPU sensor validation matrix

Entries are only added to `cpu_support` in `src/collect/pawnio.rs` after verification on physical hardware.

| CPU family | Package temp and power | Per-CCD / per-core temp | Status |
| --- | --- | --- | --- |
| AMD Zen 3 Vermeer (19h, 20h–2Fh) | Yes | Yes (`0x59954 + 4·n`) | Verified on Ryzen 7 5700X3D |
| AMD Zen 2 (17h, 31h/71h) | Yes | Neutral (`not validated on this CPU family`) | Same SMN base as Zen 3; awaiting hardware confirmation |
| AMD Zen 4 (19h, 60h–7Fh) & Zen 5 (1Ah) | Yes | Neutral (`not validated on this CPU family`) | CCD base `0x59B08 + 4·n`; awaiting hardware confirmation |
| Intel Core / Xeon with DTS + RAPL | Yes (`IntelMSR`) | Yes (all physical cores) | Verified on Xeon E5-2670 v3 (Windows 10) |

To validate a new AMD family, run `cargo run --example spike_pawnio` on that CPU, compare readings against HWiNFO or LibreHardwareMonitor, and add the table entry with a unit test.

## Memory

| Metric | Source | Elev. | Neutral state | Verification |
| --- | --- | --- | --- | --- |
| In use / total / % | `GlobalMemoryStatusEx` | | | Matches Task Manager |
| Compressed RAM and estimated raw size | `NtQuerySystemInformation(SystemStoreInformation = 109, sub = 22, ver = 3)`: `WorkingSetSize` and `WorkingSetSize × (TotalDataCompressed / TotalCompressedSize)` | | `disabled`; `not supported by Windows`; `needs elevation` | Matches `Memory Compression` `WorkingSet64` |
| Committed / limit / boot peak | `GetPerformanceInfo` (`CommitTotal`, `CommitLimit`, `CommitPeak`) | | | Verified |
| Cached (Standby + Modified) | `NtQuerySystemInformation(SystemMemoryListInformation = 80)`: sum of `PageCountByPriority[0..8]` + `ModifiedPageCount` + `ModifiedNoWritePageCount` × `PageSize` | | `needs elevation`; `not supported by Windows` | Matches Task Manager and PDH Standby/Modified |
| Paged / non-paged kernel pools | `GetPerformanceInfo` (`KernelPaged`, `KernelNonpaged`) | | | Verified |
| Pagefile usage | `NtQuerySystemInformation(SystemPagefileInformation = 18)`: sum of `TotalInUse` / `TotalSize` × `PageSize` | | `no page file`; `needs elevation` | Matches PDH `\Paging File(_Total)\% Usage` |
| Disk paging rate (pages in/out per sec) | `NtQuerySystemInformation(SystemPerformanceInformation = 2)`: Δ`PageReadCount` / Δ`DirtyPagesWriteCount` per second | | `waiting for a second sample`; `needs elevation` | Matches PDH `\Memory\Pages Input/Output` |
| RAM hardware (type, speed, slots, form factor) | SMBIOS Type 17 via `GetSystemFirmwareTable('RSMB')` (read once on startup) | | `not reported by firmware` | Verified |
| Hardware reserved memory | `GetPhysicallyInstalledSystemMemory` − `ullTotalPhys` (read once on startup) | | `not reported by firmware` | Verified |
| Bad RAM pages (silent alert if > 0) | `NtQuerySystemInformation(SystemMemoryListInformation = 80)` (`BadPageCount`) | | `needs elevation`; `not supported by Windows` | Verified |

## Disks

One row per physical disk; Windows Storage Spaces member disks are grouped beneath their virtual disk (foldable with `d`). All temperature queries run on the slow thread.

| Metric | Source | Elev. | Neutral state | Verification |
| --- | --- | --- | --- | --- |
| Friendly model name | PnP friendly name via SetupAPI (`GUID_DEVINTERFACE_DISK` + `IOCTL_STORAGE_GET_DEVICE_NUMBER`), fallback to `StorageDeviceProperty` VendorId + ProductId | | | Matches Task Manager |
| Bus type (NVMe, SATA, Spaces, USB) | `StorageDeviceProperty.BusType` | | | Verified |
| Media type (SSD or HDD) | `StorageDeviceSeekPenaltyProperty` | | `n/a` (USB flash drives, card readers, or USB bridges that decline the query) | Verified |
| Capacity (binary GiB/TB, matching Task Manager) | `IOCTL_DISK_GET_LENGTH_INFO`; fallback to `IOCTL_DISK_GET_DRIVE_GEOMETRY_EX` then `IOCTL_STORAGE_READ_CAPACITY` | A | `asleep` (spun-down HDD at discovery, retried every 60 s); `empty` (card reader without media) | Verified on 9 internal disks + 3 USB drives (`capacidade_pelas_reservas` exact byte match) |
| Free space | `GetDiskFreeSpaceExW` per drive letter, summed per physical disk every 5 s; highlights orange (`disk_low`) below 10% | | `no volume` (pool member or unmounted disk) | Matches Windows Explorer |
| Storage Space membership | GPT partition GUID `E75CAF8F-F680-4CEE-AFA3-B001E56EFC2D` (`Storage Spaces protective`) via `IOCTL_DISK_GET_DRIVE_LAYOUT_EX` | A | `asleep` | Verified (1 pool, 5 members) |
| Drive letters | `GetLogicalDrives` + `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`, refreshed every 30 s | | | Verified |
| System / pagefile flags (`S`, `P`) | `GetSystemWindowsDirectoryW` and `ExistingPageFiles` registry key mapped to disk numbers | | | Verified |
| Active time (%) | `IOCTL_DISK_PERFORMANCE` (metadata handle, does not wake sleeping disks): `100 - Δidle / ΔQueryTime`, clamped 0–100 | | | Matches PDH `\PhysicalDisk` within 0.03% without PDH's ~54 MiB memory overhead |
| Read / write throughput (B/s) | `IOCTL_DISK_PERFORMANCE`: Δ`BytesRead` / Δ`BytesWritten` per second | | | Verified (`escrita_conhecida`) |
| Average response time | `IOCTL_DISK_PERFORMANCE`: Δ(`ReadTime` + `WriteTime`) / Δ(`ReadCount` + `WriteCount`) | | | Verified |
| IOPS and queue depth | `IOCTL_DISK_PERFORMANCE`: Δ(`ReadCount` + `WriteCount`)/s and instantaneous `QueueDepth` (shown on wide screens and `--check`) | | | Verified |
| NVMe temperature (and native SATA) | `StorageDeviceTemperatureProperty` (property 52), ignoring sentinel `-32768`, every 10 s | A | | Within ≤ 1 °C of `Get-StorageReliabilityCounter` |
| SATA temperature | SMART via `IOCTL_STORAGE_PREDICT_FAILURE` (attribute 194, fallback 190; fallback `SMART_RCV_DRIVE_DATA`), every 60 s | A | `asleep` (`GetDevicePowerState` checked first); `n/a` (USB drives without SMART) | Within ≤ 1 °C of `Get-StorageReliabilityCounter`; real spin-down guard verified live on `ST3500418AS` |
| Storage Space temperature | Maximum temperature across active member disks | A | `multiple pools: mapping pending`; `asleep` (all members asleep) | Verified |
| SMART failure prediction | `PredictFailure` from `IOCTL_STORAGE_PREDICT_FAILURE` (red alert if predicted) | A | `not reported by the drive` (NVMe without IOCTL SMART); `see the member disks` (Storage Space) | Verified |

## Network

One entry per physical hardware adapter (Ethernet or Wi-Fi; virtual filter interfaces excluded).

| Metric | Source | Elev. | Neutral state | Verification |
| --- | --- | --- | --- | --- |
| Alias and description | `GetIfTable2` (`MIB_IF_ROW2.Alias`, `Description`) | | | Verified |
| Link speed | `MIB_IF_ROW2.ReceiveLinkSpeed` | | `disconnected` | Verified |
| Send / receive rates | Δ`OutOctets` / Δ`InOctets` (bits/s by default, or bytes/s via `net_unit = "bytes"`) | | | Verified |
| Packet errors (in / out) | `MIB_IF_ROW2.InErrors` / `OutErrors` (shown only when > 0) | | | Verified |

## GPU adapter

NVIDIA GPUs use NVML plus DXGI/PDH for WDDM VRAM. Non-NVIDIA GPUs (AMD, Intel) are discovered via DXGI and monitored through DXGI and WDDM PDH counters. Press `g` to switch adapters when multiple GPUs are present; the **Sensors** tab and `--check` display all GPUs.

| Metric | NVIDIA (NVML) source | AMD / Intel (non-NVML) source | Neutral state | Verification |
| --- | --- | --- | --- | --- |
| Name, driver, VBIOS | NVML | DXGI `GetDesc1` + `CheckInterfaceSupport` (WDDM driver version; no VBIOS) | | Verified |
| GPU utilization (%) | NVML `utilization.gpu` (3D/compute) | PDH `\GPU Engine(*)\Utilization Percentage` by LUID (max across physical engines, matching Task Manager) | `waiting for a second sample` (first tick) | Verified (NVML forced-fail test within 2 pts under load) |
| Dedicated VRAM used / total | PDH `\GPU Adapter Memory(*)\Dedicated Usage` matched by DXGI LUID; total from NVML | Same PDH counter; total from DXGI `DedicatedVideoMemory` | `multiple identical GPUs: mapping pending` | Matches Task Manager used VRAM |
| Shared VRAM used / total + category breakdown | PDH `\GPU Adapter Memory(*)\Shared Usage` + `\GPU Process Memory(*)\Shared Usage`; limit from DXGI `SharedSystemMemory` | Same | | Verified |
| Physical VRAM (used, free, reserved) | NVML `memory_info` v2 | — | `needs NVML (NVIDIA only)` | Matches `nvidia-smi` |
| Encoder / decoder (%) | NVML | PDH `*Encode*` / `*Decode*` / `VideoCodec` engines | `no video encode/decode engine reported` | Verified on NVIDIA; AMD/Intel engine names follow WDDM docs |
| Top other engine (Copy, Compute, OFA) | PDH `\GPU Engine(*)` (~1 ms/tick) | Same | `waiting for a second sample`; `no other engine reported` | Verified |
| Temperature, slowdown limit, clocks, power/limit, fans (%/RPM), PCIe link & TX/RX, P-state, throttle reasons | NVML (PCIe TX/RX runs on slow thread) | — | `stopped` (0 RPM fan); `not reported by the driver` (mobile limits); `needs NVML (NVIDIA only)` | Verified on RTX 5070 Ti and RTX 3060 |

## GPU per process (GPU tab)

| Metric | Source | Elev. | Neutral state | Verification |
| --- | --- | --- | --- | --- |
| Local, non-local (spill), and paged VRAM | PDH `\GPU Process Memory(*)`: `Local Usage`, `Non Local Usage`, `Total Committed` (`paged = max(committed - local - non_local, 0)`) | | | Verified (`fps_probe` 256 MiB allocation → 270 MiB local) |
| Per-engine utilization (3D, Copy, Enc, Dec, Comp) | PDH `\GPU Engine(*)\Utilization Percentage` (opened only while **GPU** tab is visible; `GPU%` = max engine, matching Task Manager) | | `waiting for a second sample` | Verified (`fps_probe`, ~800 instances in 2.4 ms) |
| Process CPU % and RAM | `SystemProcessInformation` | | | Verified |
| Loaded GPU runtimes (CUDA, Vulkan, D3D9–12, OpenGL, OpenCL, ONNX, DirectML, NVENC/NVDEC) | **On demand** (`Enter` on selected row) via Toolhelp module snapshot; never runs on the active game or any RTSS-hooked PID | A | `protected`; `skipped: 3D app hooked by RTSS` | Verified |

## Game FPS, frametime, and frame generation

RTSS identifies the foreground 3D game and provides API, resolution, and GPU frame time. Frame timestamps come from, in priority order:

1. **ETW real-time session** (`DXGI Present_Start` filtered by PID + `PCLStatsTraceLoggingProvider` Reflex markers): exact for D3D10/11/12 even when the game opened before `wintop` (labeled `ETW: exact`).
2. **RTSS frametime pipe** (`\\.\pipe\RTSS_Frametime`): exact per-frame delivery for Vulkan, OpenGL, and D3D9 when `wintop` opened before the game (labeled `pipe: exact`).
3. **RTSS Shared Memory v2** (`RTSSSharedMemoryV2`, 250 ms polling): fallback when neither ETW nor the pipe delivers frames (labeled `approx.`).

| Metric | Source | Elev. | Neutral state | Verification |
| --- | --- | --- | --- | --- |
| Active game (name, PID) | `RTSSSharedMemoryV2` active 3D entry (period < 2 s, outside `[rtss] ignored`; foreground tie-breaker) | | `no 3D game in focus` | Verified |
| 3D API and resolution | RTSS `dwFlags & 0xFFFF`, `dwResolutionX/Y` (v2.20+) | | | Verified |
| Presented FPS and frametime (cur / min / max) | ETW DXGI > RTSS pipe > RTSS Shared Memory | A (ETW) | `approx. (game opened before wintop)`; `no frames in the last second` | Verified (`fps_probe`, Deadlock, Zenless Zone Zero) |
| 1% and 0.1% lows | Computed internally over a 60 s sliding window per game (recalculated every 1 s) | | `approx.`; `waiting for samples` (< 100 frames) | Verified (`fps_probe` 19.96 / 19.90 vs 20.00 expected) |
| Real FPS and frame generation multiplier | ETW `Intel-PresentMon` (`PresentFrameType`/`FlipFrameType` for XeSS-FG, AMD FSR-FG, AMD AFMF, DLSS; `AppSimulationStart`) and NVIDIA Reflex `PCLStatsEvent` (`SIMULATION_START`) / `PCLStatsEventV3` marker 22 (`Value` = multiplier); dynamic ratio `(Nx)` | A | Hidden when frame generation is off or no FG/latency provider is present | Verified (Zenless Zone Zero MFG 4x, S.T.A.L.K.E.R. 2 DLSS/FSR/XeSS-FG, Indiana Jones Vulkan, and `fps_probe --fg 4`) |
| GPU busy / frame time and bottleneck | RTSS v2.21 `dwGpuActiveRenderTime` / `dwGpuFrameTime` | | `unavailable in this game` (when 0) | Verified |

## Processes (Processes tab)

| Metric | Source | Elev. | Neutral state | Verification |
| --- | --- | --- | --- | --- |
| PID, name, parent tree, CPU %, private working set, private commit, threads, handles, disk read/write B/s | `NtQuerySystemInformation(SystemProcessInformation)` (single call, opens no process handles; slow thread, only active when **Processes** or **GPU** tab is visible) | | `waiting for the first collection` | Verified (`carga_conhecida`, `memoria_conhecida`, `escrita_conhecida`) |

## Sensors (Sensors tab)

Aggregates physical sensor metrics already collected by the fast and slow threads into a multi-column `Value / Min / Max` session table (`r` resets): CPU (Tctl, CCDs or Intel Package + all cores, package power, clock), every GPU (temperature, slowdown limit, power and limit, all four clocks, all fans in % and RPM, P-state, throttling, PCIe link and TX/RX, driver, VBIOS), and every disk's temperature and SMART status.

## Diagnostics

| Metric | Source | Verification |
| --- | --- | --- |
| Per-source health (`OK`, neutral, fail + cause) and PawnIO/RTSS ACL audit | `wintop --check` and `wintop --check --json` | Verified |
| Self CPU % and RAM (private WS + commit) | `GetProcessTimes / GetSystemTimes`, `GetProcessMemoryInfo` (`PROCESS_MEMORY_COUNTERS_EX2`; fallback to process list before Win11 22H2) | Matches Windows counters within 0.001% |
