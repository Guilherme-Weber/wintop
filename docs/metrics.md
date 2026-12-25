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
| AMD Zen 3+ Rembrandt (19h, 40h–4Fh) | Yes | Neutral (`monolithic APU (no CCD sensors)`) | Verified on Ryzen 7 7735HS |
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
| Storage Space membership | GPT partition GUID `E75CAF8F-F680-4CEE-AFA3-B001E56EFC2D` (`Storage Spaces protective`) via `IOCTL_DISK_GET_DRIVE_LAYOUT_EX` | A | `asleep` | Verified (1 pool, 5 members; 2 pools, 4 + 2 members) |
| Storage Space of each member | Pool GUID in the bus-specific data of the virtual disk's `StorageDeviceProperty`, matched to the one in the `SPACEDB` header of the member's protective partition (one 4 KB read, only with several pools and never on a spun-down disk) | A | `asleep`; `pool without a virtual disk` | Matches `Get-StoragePool \| Get-PhysicalDisk` (2 pools, 4 + 2 members) |
| Drive letters | `GetLogicalDrives` + `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS`, refreshed every 30 s; `subst` letters (`QueryDosDeviceW` target `\??\...`) are left out | | | Verified |
| System / pagefile flags (`S`, `P`) | `GetSystemWindowsDirectoryW` and `ExistingPageFiles` registry key mapped to disk numbers | | | Verified |
| Active time (%) | `IOCTL_DISK_PERFORMANCE` (metadata handle, does not wake sleeping disks): `100 - Δidle / ΔQueryTime`, clamped 0–100 | | | Matches PDH `\PhysicalDisk` within 0.03% without PDH's ~54 MiB memory overhead |
| Read / write throughput (B/s) | `IOCTL_DISK_PERFORMANCE`: Δ`BytesRead` / Δ`BytesWritten` per second | | | Verified (`escrita_conhecida`) |
| Average response time | `IOCTL_DISK_PERFORMANCE`: Δ(`ReadTime` + `WriteTime`) / Δ(`ReadCount` + `WriteCount`) | | | Verified |
| IOPS and queue depth | `IOCTL_DISK_PERFORMANCE`: Δ(`ReadCount` + `WriteCount`)/s and instantaneous `QueueDepth` (shown on wide screens and `--check`) | | | Verified |
| NVMe temperature (and native SATA) | `StorageDeviceTemperatureProperty` (property 52), ignoring sentinel `-32768`, every 10 s | A | | Within ≤ 1 °C of `Get-StorageReliabilityCounter` |
| SATA temperature | SMART via `IOCTL_STORAGE_PREDICT_FAILURE` (attribute 194, fallback 190; fallback `SMART_RCV_DRIVE_DATA`), every 60 s | A | `asleep` (`GetDevicePowerState` checked first); `n/a` (USB drives without SMART) | Within ≤ 1 °C of `Get-StorageReliabilityCounter`; real spin-down guard verified live on `ST3500418AS` |
| Storage Space temperature | Maximum temperature across the active member disks of its pool | A | `asleep` (all members asleep) | Verified |
| SMART failure prediction | `PredictFailure` from `IOCTL_STORAGE_PREDICT_FAILURE` (red alert if predicted) | A | `not reported by the drive` (NVMe without IOCTL SMART); `see the member disks` (Storage Space) | Verified |

## Network

One entry per physical hardware adapter (Ethernet or Wi-Fi; virtual filter interfaces excluded).

| Metric | Source | Elev. | Neutral state | Verification |
| --- | --- | --- | --- | --- |
| Alias and description | `GetIfTable2` (`MIB_IF_ROW2.Alias`, `Description`) | | | Verified |
| Link speed | `MIB_IF_ROW2.ReceiveLinkSpeed` (and TX/RX rates on Wi-Fi when asymmetric) | | `disconnected` | Verified |
| Wi-Fi details (SSID, standard, band, channel, signal %, RSSI dBm, security) | Native Wi-Fi API (`wlanapi.dll`: `WlanQueryInterface` + `WlanGetNetworkBssList`, opened only when an 802.11 adapter exists, refreshed every 5 s to keep fast-thread latency low) | | Hidden on Ethernet / disconnected Wi-Fi | Verified (RZ616 Wi-Fi 6E) |
| Send / receive rates | Δ`OutOctets` / Δ`InOctets` (bits/s by default, or bytes/s via `net_unit = "bytes"`) | | | Verified |
| Packet errors (in / out) | `MIB_IF_ROW2.InErrors` / `OutErrors` (shown only when > 0) | | | Verified |

## GPU adapter

NVIDIA GPUs use NVML plus DXGI/PDH for WDDM VRAM. AMD GPUs use ADLX (`amdadlx64.dll`, matched by LUID) complemented by ADL2 (`atiadlxx.dll`, `ADL2_New_QueryPMLogData_Get`) and Windows PnP (`DEVPKEY_PciDevice_CurrentLink*`), plus DXGI/PDH for WDDM VRAM and video/other engines. Other GPUs (Intel, or NVIDIA/AMD without their telemetry DLL) fall back to DXGI and WDDM PDH counters. Press `g` to switch adapters when multiple GPUs are present; the **Sensors** tab and `--check` display all GPUs.

| Metric | NVIDIA (NVML) source | AMD (ADLX + ADL2) / Intel (DXGI+PDH) source | Neutral state | Verification |
| --- | --- | --- | --- | --- |
| Name, driver, VBIOS | NVML | AMD: ADLX `Name`, `AMDWindowsDriverVersion`, `BIOSInfo`; Intel/fallback: DXGI `GetDesc1` + `CheckInterfaceSupport` (no VBIOS) | `not reported by AMD driver` | Verified (RTX 5070 Ti, Radeon 680M) |
| GPU utilization (%) | NVML `utilization.gpu` (3D/compute) | AMD: ADLX `GPUUsage` (fallback ADL2/PDH); Intel/fallback: PDH `\GPU Engine(*)\Utilization Percentage` by LUID (max across physical engines, matching Task Manager) | `waiting for a second sample` (first tick) | Verified (NVML forced-fail test, Radeon 680M) |
| Dedicated VRAM used / total | PDH `\GPU Adapter Memory(*)\Dedicated Usage` matched by DXGI LUID; total from NVML; per-process breakdown from `Local Usage` on discrete GPUs and `Dedicated Usage` on UMA/iGPUs | Same PDH counters; total from DXGI `DedicatedVideoMemory` | `multiple identical GPUs: mapping pending` | Matches Task Manager used VRAM |
| Shared VRAM used / total + category breakdown | PDH `\GPU Adapter Memory(*)\Shared Usage` + `\GPU Process Memory(*)\Shared Usage`; limit from DXGI `SharedSystemMemory` | Same | | Verified |
| Physical VRAM (used, free, reserved) | NVML `memory_info` v2 | — | `not reported by AMD driver`; `needs NVML (NVIDIA only)` | Matches `nvidia-smi` |
| Encoder / decoder (%) or unified video codec (%) | NVML | PDH `*Encode*` / `*Decode*` / `*Codec*` engines (GPUs exposing unified `*Codec*` without dedicated `*Encode*`, such as AMD VCN, display a single `codec` graph instead of duplicating encode/decode) | `no video encode/decode engine reported` | Verified on NVIDIA and AMD (`Video Codec 0` / `Video Decode 1`) |
| Top other engine(s) (Copy, Compute, OFA) | PDH `\GPU Engine(*)` (~1 ms/tick; excludes `3D` and `* 3D` such as `High Priority 3D`); GPUs with unified video `codec` also display the 2nd busiest non-3D/non-video engine in the 3rd graph slot | Same | `waiting for a second sample`; `no other engine reported` | Verified on NVIDIA and AMD |
| Temperature, clocks, power/limit, fans, PCIe link, throttle, mem activity | NVML (plus slowdown limit, SM clock, P-state, and slow-thread PCIe TX/RX; fans read every 2 s) | AMD: ADLX (temp, gfx/mem clocks, power/TBP — labeled `APU pkg` on integrated APUs — fan RPM/duty) + ADL2 PMLog (VCN video clock, throttle reasons, mem activity, fan fallback) + PnP PCIe link; Intel/fallback: — | `stopped` (0 RPM fan); `integrated GPU (no dedicated fan)`; `not applicable (AMD)`; `not reported by AMD driver`; `not reported by the driver`; `needs NVML (NVIDIA only)` | Verified on RTX 5070 Ti, RTX 3060, and Radeon 680M |
| Thermal margin (°C left before the maximum operating temperature) | `nvmlDeviceGetMarginTemperature` (v1 struct), resolved with `GetProcAddress` from the already loaded `System32\nvml.dll`, read when the core temperature changes or after 5 s; the same value as `nvidia-smi`'s `GPU Current T.Limit Temp`, measured against the GPU maximum operating temperature (88 °C on the RTX 5070 Ti), so it is 2 °C smaller than `slowdown limit - temperature` (`docs/divergences.md`) | — | `not supported by NVML` (older driver or GPU); `not reported by AMD driver`; `needs NVML (NVIDIA only)` | Verified (RTX 5070 Ti, driver 621.01: 34 °C margin at 54 °C core; 40 °C at 48 °C, equal to `nvidia-smi` T.Limit, with an 88 °C maximum operating and a 90 °C slowdown limit) |

## GPU per process (GPU tab)

| Metric | Source | Elev. | Neutral state | Verification |
| --- | --- | --- | --- | --- |
| Local, non-local (spill), and paged VRAM | PDH `\GPU Process Memory(*)`: `Local Usage`, `Non Local Usage`, `Total Committed` (`paged = max(committed - local - non_local, 0)`); on UMA/iGPUs (`non_local == 0 && local > dedicated`), splits `Dedicated Usage` and `Shared Usage` across the `VRAM` and `Shared` columns while preserving exact `paged` | | | Verified (`fps_probe` 256 MiB allocation → 270 MiB local; Radeon 680M UMA) |
| Per-engine utilization (3D, Copy, Enc/Dec or unified Codec, Comp) | PDH `\GPU Engine(*)\Utilization Percentage` (opened only while **GPU** tab is visible; `GPU%` = max engine, matching Task Manager; GPUs with unified video codec collapse `Enc`/`Dec` into `Codec`) | | `waiting for a second sample` | Verified (`fps_probe`, ~800 instances in 2.4 ms; Radeon 680M) |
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
| CPU busy / CPU wait (ms, 1 s average) | ETW DXGI `Present_Start` (42) and `Present_Stop` (43) on the dominant swap chain, PresentMon definitions: busy = previous `Present_Stop` to this `Present_Start`, wait = time inside `Present()`; a failed `Present_Stop` is ignored. With frame generation the swap chain also presents the generated frames, so busy and wait come from the Reflex PCL `PRESENT_START` (marker 4) and `PRESENT_END` (5) of each real frame instead | A | Hidden when the frames come from the RTSS pipe or Shared Memory (no DXGI events), and with frame generation in a game without Reflex markers | Unit tests (`etw_cpu_busy_wait_and_reflex_render_latency`, `framegen_cpu_busy_wait_per_real_frame_from_reflex_markers`); verified live 2026-12-13: busy + wait equals the frametime in S.T.A.L.K.E.R. 2 (D3D12) and Days Gone (D3D11), and one real frame with 3x frame generation in S.T.A.L.K.E.R. 2 and Indiana Jones (Vulkan) |
| Render latency (approx., ms, 1 s average) | NVIDIA Reflex `PCLStatsEvent`: `SIMULATION_START` to `PRESENT_END` of the same `FrameID`; excludes the time until the frame reaches the display, hence `approx.` | A | Hidden in games without Reflex PCL markers | Unit test (`etw_cpu_busy_wait_and_reflex_render_latency`); verified live 2026-12-13 in S.T.A.L.K.E.R. 2: ~20.4 ms against 17.6–22.3 ms in the NVIDIA driver's `AsyncRenderLatencyInfo` event (with frame generation see `divergences.md`) |

## Processes (Processes tab)

| Metric | Source | Elev. | Neutral state | Verification |
| --- | --- | --- | --- | --- |
| PID, name, parent tree, CPU %, private working set, private commit, threads, handles, I/O read/write B/s (disk, network, and cache) | `NtQuerySystemInformation(SystemFullProcessInformation)` (class 148, administrator only, same cost as class 5: ~1.7 ms for 310 processes; falls back to class 5 `SystemProcessInformation` when refused); single call, opens no process handles; slow thread, only active when **Processes** or **GPU** tab is visible | A | `waiting for the first collection` | Verified (`carga_conhecida`, `memoria_conhecida`, `escrita_conhecida`) |
| User (optional `User` column, `proc_user_col`) | Class 148 extension `UserSidOffset` (relative to the extension, which follows the thread array), resolved with `LookupAccountSidW` and cached (up to 256 SIDs); SID string when the account cannot be resolved | A | `-` with the class 5 fallback | Verified (spike: 302 of 302 processes with a SID) |
| Real disk read/write B/s (optional `Disk` column, `proc_disk_col`) | Class 148 extension `DiskCounters` (bytes that reached the storage stack, unlike the I/O counters that include network and cache) | A | `-` with the class 5 fallback | Unit tests (`fuzz_full_process_list`) |
| Executable path (`Path` column, `proc_path_col`, on by default) | Class 148 `ImageName`, which holds the full NT path (`\Device\HarddiskVolume5\...\app.exe`): the file name goes to the `Name` column (the one the identity and critical-process checks compare) and the path is converted to a DOS path with the drive letter map (`QueryDosDeviceW`, reused for 30 s); the last column, it takes the spare width and is the first dropped on a narrow screen | | `-` (gray) with the class 5 fallback (not elevated) and for kernel processes (System, Registry); the NT path as it is when no drive letter maps the volume | Unit tests (`class148_image_path_splits_into_name_and_path`, `path_column_shows_executable_path_and_name_stays_short`) and `lista_real_tem_o_proprio_processo` (own test binary path, `csrss.exe` listed by its file name) |
| Network received/sent per second (`Net in` / `Net out` columns, `proc_net_cols`, on by default) | ETW real-time session `wintop-net-s<session>` on `Microsoft-Windows-Kernel-Network` (events 10/11, 26/27, 42/43, 58/59: TCP and UDP data over IPv4 and IPv6, with the owning PID and size; event-ID filter), no process handle; the session exists only while the columns are on screen (`View::net`); loopback left out; in the unit of `net_unit` | A | `0` (gray) without traffic; if the session cannot start, both columns show `fail` (red) with the cause in the table header, counted in the footer | Verified (`known_udp_traffic`, HTTPS download of known size); unit tests (`fuzz_kernel_network_events`, `network_columns_drive_collection_and_show_failure`) |
| Connections (optional `Conns` column, `proc_conns_col`) | Count of IPv4/IPv6 TCP and UDP sockets owned by the PID from `GetExtendedTcpTable` / `GetExtendedUdpTable` (`*_OWNER_PID_ALL`, system-wide tables, no process handle); read only while the column is on screen (`View::conns`); a system without IPv6 answers `ERROR_NOT_SUPPORTED`, read as an empty table | | `0` (gray) when the PID owns no socket; any other table error turns the column into `fail` (red) with the cause in the table header, counted in the footer | Unit tests (`fuzz_proc_net_tables`, `socket_count_only_when_asked`, `conns_column_drives_collection_and_shows_table_failure`) |
| Process detail (`Enter`): path, package, user, session, parent, start time, CPU user/kernel time, context switches, peak working set, virtual size, hard faults, base priority, cumulative I/O and real disk bytes, live CPU/RAM graphs, socket list (`r` refreshes) | Same class 148 snapshot; image path from `SystemProcessIdInformation` (as `o`); socket list from the same TCP/UDP tables, filtered by PID | A | `-` for fields missing with the class 5 fallback | Snapshot tests (`proc_detail_modal_renders_and_records_hitboxes`) |
| Command line (process detail, `c`, on demand) | `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `NtQueryInformationProcess(ProcessCommandLineInformation)` (no `PROCESS_VM_READ`), after the identity check (name + creation time); never on the active game, any RTSS-hooked PID, PIDs 0-4, or processes younger than 5 s | A | `protected`; `skipped: 3D app hooked by RTSS (anticheat safety)`; `skipped: started less than 5 s ago (anticheat safety)`; `process changed: select it again`; `already exited`; `empty` | Unit tests (`fuzz_command_line_buf`) |
| CPU affinity & priority (on demand, keys `a` / `n`, single process or full subtree) | `OpenProcess` (`PROCESS_QUERY_LIMITED_INFORMATION` / `PROCESS_SET_INFORMATION`), `GetProcessAffinityMask` / `SetProcessAffinityMask`, `GetPriorityClass` / `SetPriorityClass`; never opens critical system processes; games and RTSS-hooked 3D apps are allowed (no memory read) | | `protected` (critical process, or access denied by Windows or an anticheat) | Verified (`roundtrip_afinidade_e_prioridade_em_processo_filho`) |

## Sensors (Sensors tab)

Aggregates physical sensor metrics already collected by the fast and slow threads into a multi-column `Value / Min / Max` session table (`r` resets): CPU (Tctl, CCDs or Intel Package + all cores, package power, clock), every GPU (temperature, slowdown limit, power and limit, all four clocks, all fans in % and RPM, P-state, throttling, PCIe link and TX/RX, driver, VBIOS), and every disk's temperature and SMART status. Also renders a `temperatures` panel with long-term over-time graphs for all measured temperatures (5 s buckets preserving peaks, up to 1 h of history with max-pooling; `z` cycles Split / Graphs / Table, `Esc` returns to Split).

## Events (Events tab)

Session log of transitions derived from the metrics above (no extra collection): up to 200 entries, newest first, with a category filter (`←` / `→`) and `c` to clear. Thresholds are set in `F2` Options and saved to `config.toml`; `0` turns an alert off.

| Event | Trigger | Neutral state | Verification |
| --- | --- | --- | --- |
| GPU throttling | GPU throttle reasons become active (`idle`, and `power cap` on APUs, are normal operation and ignored); the entry grows in place with the reasons, duration, and peak power | | Unit tests (`gpu_throttle_and_temp_episodes_extend_in_place_with_hysteresis`, `apu_power_cap_is_ignored_as_normal_operation`) |
| CPU temperature | Main CPU temperature (AMD Tctl or Intel package) reaches `cpu_temp_alert_c` (default 90 °C, 2 °C hysteresis); logs peak and duration | Off when set to `0` | Unit tests (`gpu_throttle_and_temp_episodes_extend_in_place_with_hysteresis`) |
| GPU temperature | GPU temperature reaches `gpu_temp_alert_c` (default 85 °C, 2 °C hysteresis); logs peak and duration | Off when set to `0` | Unit tests (`gpu_throttle_and_temp_episodes_extend_in_place_with_hysteresis`) |
| Game started / stopped | RTSS active game appears (name, API, resolution, frame generation) or ends (duration) | | Unit tests (`game_start_fps_drop_with_cooldown_and_stop`) |
| FPS drop | Presented FPS falls `fps_drop_alert_pct` % (default 30 %) below the game's moving average (exponential, 10 % weight per sample); armed after 5 s of play and an average of at least 20 FPS; 10 s cooldown | Off when set to `0` | Unit tests (`game_start_fps_drop_with_cooldown_and_stop`) |
| SMART predicted failure | Disk SMART status changes to predicted failure | | Unit tests (`disk_smart_low_space_and_ring_cap`) |
| Low disk space | A disk falls under 10 % free space (re-arms above 12 %) | | Unit tests (`disk_smart_low_space_and_ring_cap`) |

## Power / Battery (laptops)

Shown in the top bar, **Sensors** tab, and `--check` only when a system battery is present (hidden on desktops without a battery). Polled every 5 s.

| Metric | Source | Elev. | Neutral state | Verification |
| --- | --- | --- | --- | --- |
| AC / battery status, charge %, power rate (W), remaining time | `GetSystemPowerStatus` + `CallNtPowerInformation(SystemBatteryState)` | | Hidden on desktops without battery | Verified (Lenovo Ryzen 7 7735HS laptop) |

## Diagnostics

| Metric | Source | Verification |
| --- | --- | --- |
| Per-source health (`OK`, neutral, fail + cause) and PawnIO/RTSS ACL audit | `wintop --check` and `wintop --check --json` | Verified |
| Self CPU % and RAM (private WS + commit) | `GetProcessTimes / GetSystemTimes`, `GetProcessMemoryInfo` (`PROCESS_MEMORY_COUNTERS_EX2`; fallback to process list before Win11 22H2) | Matches Windows counters within 0.001% |
