# Historical feasibility spike (Stage 0)

> [!NOTE]
> **Historical record (2026-11-20).** This document records the initial standalone Rust proof-of-concept spikes in `examples/` run before implementing `wintop`'s production collectors. For current v1.4.7 measurements and verification status, see [docs/benchmarks.md](../benchmarks.md) and [docs/metrics.md](../metrics.md).

Executed elevated on 2026-11-20 on the primary development machine: AMD Ryzen 7 5700X3D (family 19h, model 21h), ASUS TUF GAMING X570-PLUS, NVIDIA RTX 5070 Ti (driver 621.01), Windows 11 Pro for Workstations, RTSS 7.3.7, PawnIO 2.2.0, `PawnIO.Modules` 0.2.12.

Each spike lives in `examples/` (`cargo run --example <name>` from an elevated terminal).

## 1. CPU temperature and power (`spike_pawnio`)

| Item | Result |
| --- | --- |
| PawnIO loading | `PawnIOLib.dll` (2.0.0) resolved from registry `InstallLocation` (no hardcoded fallback); `AMDFamily17.bin` loaded in 1.5 ms |
| Unelevated access | `\\?\GLOBALROOT\Device\PawnIO` returns access denied (expected) |
| Tctl (SMN `0x59800`) | Run 1: 53.6–54.1 °C vs Afterburner 53.6–54.2 °C; Run 2: 58.8–60.0 °C vs 58.9–60.0 °C (within ≤ 0.2 °C) |
| CCD1 (SMN `0x59954`) | 43–54 °C (single CCD on 5700X3D) |
| Package power (MSR `0xC001029B`) | 44–53 W (unit `1.526e-5` J per count) |
| Cycle cost (Tctl + 2 CCD + 1 MSR) | 107–305 µs |
| Boot persistence | PawnIO registers as a PnP device (`ROOT\PAWNIO\0000`). Confirmed working after reboot on 2026-11-21 (`--check`: 149 OK, 0 failures; Tctl 54.2 °C, CCD1 51.8 °C, 44.8 W). |

Implementation constraints established:
- Guard every SMN read with `Global\Access_PCI` (shared convention with HWiNFO and LibreHardwareMonitor) with a DACL allowing unelevated monitors to cooperate.
- Treat `pawnio_execute` succeeding with `written == 0` as an error, never as `0`.
- Keep LGPL-2.1 `.bin` modules as separate files in `modules/` alongside source code in `modules/source/`.

## 2. Disks (`spike_discos`)

| Disk | Model | Bus | Type | Capacity | Pool | Temperature | Source | Latency |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 0 (`E:`) | Netac SSD 512GB | SATA | SSD | 476.9 GB | | 38–39 °C | SMART 194 | 2–37 ms |
| 1 | HGST HCC545050A7E380 | SATA | HDD | 465.8 GB | member | 35–36 °C | SMART 194 | 2–64 ms |
| 2 | ST3500418AS | SATA | HDD | 465.8 GB | member | 37–38 °C | SMART 194 | 35–42 ms |
| 3 | WDC WD10SPZX-75Z10T0 | SATA | HDD | 931.5 GB | member | 35–36 °C | SMART 194 | 16–156 ms |
| 4 | ST3500413AS | SATA | HDD | 465.8 GB | member | 39–41 °C | SMART 194 | 49–58 ms |
| 5 | ST1000DM010-2EP102 | SATA | HDD | 931.5 GB | member | 38–39 °C | Native IOCTL | 38–63 ms |
| 6 (`D:`) | NV900-1T | NVMe | SSD | 931.5 GB | | 45 °C | Native IOCTL | 5 ms |
| 7 (`C:`) | NE-512 | NVMe | SSD | 476.9 GB | | 47–48 °C | Native IOCTL | 0.3 ms |
| 8 (`F:`) | Msft Storage Space | Spaces | HDD | 3147.0 GB | virtual | 41 °C | Max of members 1–5 | — |

Cross-checked against PowerShell `Get-StorageReliabilityCounter` (within ≤ 1 °C). Because SMART queries take up to 156 ms, all disk temperature queries were moved to the slow thread. Storage Spaces members are identified without WMI via the GPT protective partition GUID (`E75CAF8F-F680-4CEE-AFA3-B001E56EFC2D`).

## 3. RTSS (`spike_rtss`)

| Item | Result |
| --- | --- |
| Shared Memory | `RTSSSharedMemoryV2` v2.21, 5,578,752-byte view; `sizeof(APP_ENTRY) = 12416` |
| Signature | Multi-char `u32` (`0x52545353`); `0xDEAD` indicates RTSS shutdown |
| Pipe DACL & instances | Unelevated medium-integrity clients (`runas /trustlevel:0x20000`) connect with `GRGW` DACL; 8 instances required because overlays (`gameoverlayui64.exe`) hold idle instances |
| Live game run (Deadlock, 90 s, opened after server) | 7,435 frames delivered without loss (up to 232 FPS); exact 1% low 7.4 FPS, 0.1% low 1.3 FPS (1,486 ms loading spike) vs Shared Memory fallback 1% low ~5.0 FPS (199 samples) |
| Game opened before server | Hook did not connect within 60 s (resolved later in v1.2 by adding ETW DXGI frame capture) |

## 4. NVML (`spike_nvml`)

All 33 queries (3 system + 30 GPU) succeeded on RTX 5070 Ti (NVML 13.621.01):
- Initialization: 17 ms (`nvml.dll` loaded strictly from `GetSystemDirectoryW`).
- Standard queries: 0–1.6 ms.
- PCIe TX/RX throughput: ~23 ms each (moved to the slow thread).
- Per-process VRAM returns `[N/A]` under WDDM, confirming PDH as the required source.
