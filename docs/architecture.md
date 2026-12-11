# Architecture and security model

`wintop` is a single native Windows executable written in Rust (edition 2024). It separates hardware collection from terminal rendering across three worker threads and enforces strict boundaries because the process runs elevated.

## Threading and data flow

```mermaid
flowchart LR
    subgraph Engine["Collection Engine (src/engine.rs)"]
        Fast["Fast thread (1 s default, 100 ms–10 s)\nCPU, PawnIO, RAM, Disk I/O, Net, NVML, GPU engines"]
        Slow["Slow thread (>= 2 s)\nNVML PCIe, Disk temps/SMART, Processes*, GPU Procs*"]
        Rtss["RTSS / ETW thread (250 ms game / 1 s idle)\nETW DXGI + Reflex PCL, RTSS Pipe, RTSS SHM v2"]
    end

    Shared["Arc snapshots + sequence numbers\n(Mutex + Condvar)"]
    UI["Main UI thread (src/ui/)\nratatui renderer + event loop"]
    Config["Async config saver\n(toml_edit + userfile)"]

    Fast --> Shared
    Slow --> Shared
    Rtss --> Shared
    Shared --> UI
    UI -->|"+/-, tab, filter, rtss_ignored"| Engine
    UI -->|"Settings changes"| Config
```

*\*Processes (`SystemProcessInformation`) and per-process GPU engine counters run on the slow thread only when the **Processes** or **GPU** tab is active. Switching to one of those tabs sends an immediate wake signal (`kick`) so the first view populates without waiting for the next slow tick.*

### Key design choices

- **Isolated collectors:** every collector call runs inside `std::panic::catch_unwind` (with `panic = "unwind"` in `[profile.release]`). A panic in one collector turns that metric red with the failure reason instead of crashing the interface.
- **Zero-copy snapshot publishing:** threads publish immutable `Arc<Fast>`, `Arc<Slow>`, and `Arc<Fps>` snapshots paired with monotonic sequence numbers. The UI thread only pulls what changed.
- **One metric catalogue:** `src/catalog.rs` walks every snapshot once, declaring each metric with a stable key (`memory.standby`, `disk.3.free`), a label, and a lazy formatter. `--check`, `--check --json`, the debug log, and the footer failure count all consume that walk, so a metric added there cannot be missing from any of them. Terms are defined in [`GLOSSARY.md`](../GLOSSARY.md).
- **Single NVML instance:** `nvml.dll` is initialized once and shared between the fast thread (utilization, clocks, power, fans, memory) and the slow thread (PCIe TX/RX throughput, which costs ~23 ms per call).
- **Event-driven shutdown and sleep:** threads block on a `Condvar` (or `WaitForSingleObject` / overlapped I/O event for the RTSS named pipe) rather than polling. Changing the refresh interval with `+` or `-` takes effect immediately, and `Ctrl+C` or closing the console window stops the engine cleanly.
- **No external background bloat:** `wintop` replaces Task Manager and MSI Afterburner without bundling drivers inside its binary. CPU sensors use the signed external PawnIO driver (`modules/*.bin` kept as separate LGPL-2.1 files), and game identification uses RTSS if installed while frame timing uses Windows ETW (`DXGI` + NVIDIA Reflex `PCLStatsTraceLoggingProvider`) first.

## Frame timing pipeline

When a 3D game is in focus, `wintop` resolves frame metrics through a three-tier fallback chain:

1. **ETW real-time session (`wintop-fps-s<session>`):** subscribes to DXGI `Present_Start` filtered by the active game's PID, plus NVIDIA `PCLStatsTraceLoggingProvider` (`SIMULATION_START` and `NUM_PRESENTS_IN_BATCH`) and the cross-vendor `Intel-PresentMon` provider (`PresentFrameType`, `FlipFrameType`, and `AppSimulationStart` for AMD FSR FG, Intel XeSS-FG, AMD AFMF, and DLSS). Works even when the game started before `wintop`, covers D3D10, D3D11, and D3D12, and shows `ETW: exact`.
2. **RTSS frametime named pipe (`\\.\pipe\RTSS_Frametime`):** 8 overlapped pipe instances receiving per-frame `{dwApp, dwFrametime}` records from the RTSS hook. Used for APIs without DXGI ETW presents (Vulkan, OpenGL, D3D9) when `wintop` opened before the game, labeled `pipe: exact`.
3. **RTSS Shared Memory v2 (`RTSSSharedMemoryV2`):** sampled every 250 ms as a fallback when neither ETW nor the pipe delivers frames (for example, a Vulkan game opened before `wintop`), labeled `approx.`.

`wintop` computes 1% and 0.1% lows internally over a 60-second sliding window per game in $O(n)$ without per-tick allocation, because RTSS only populates its built-in low fields in benchmark recording mode.

## Anticheat safety rules

Games with kernel anticheats monitor external processes that open handles to the game executable. `wintop` enforces two hard rules:

- **Process listing never opens process handles:** the **Processes** tab and game RAM metric read `NtQuerySystemInformation(SystemProcessInformation)` in a single kernel call.
- **No module inspection on games:** pressing `Enter` on the **GPU** tab inspects loaded GPU runtime DLLs via Toolhelp snapshots on demand, but `wintop` explicitly refuses to inspect the active game PID or any PID hooked by RTSS (`skipped: 3D app hooked by RTSS`), and revalidates the PID identity and RTSS Shared Memory immediately before opening the snapshot.

## Security model for an elevated process

Because `wintop.exe` carries a `requireAdministrator` manifest, and `wintop --install` allows any unelevated process in the user session to trigger the elevated scheduled task without a UAC prompt, `wintop` treats every user-writable path, IPC channel, and downloaded byte as untrusted input.

### Binary and DLL loading

- **Static imports:** `build.rs` passes `/DEPENDENTLOADFLAG:0x800` to the MSVC linker so Windows resolves static DLL imports strictly from `System32` before `main` runs.
- **Dynamic DLLs:** `win::harden_dll_search()` calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`. `nvml.dll` is loaded by absolute path from `GetSystemDirectoryW`, and `PawnIOLib.dll` is loaded from its registry `InstallLocation` after verifying it is a local absolute path (`RRF_NOEXPAND`, no environment variable expansion) inside a protected directory tree.
- **PawnIO modules:** `read_module_safe` reads `.bin` files from `<exe_dir>\modules\` while rejecting reparse points, hardlinks, and non-local paths.

### No-UAC installation (`src/install/`)

`wintop --install` configures a scheduled task (`wintop`) running with highest privileges for the interactive user logon, triggered by a Start menu shortcut:

- **Protected install directory only:** refuses to install anywhere other than `<Program Files>\wintop`.
- **ACL whitelist verification:** before creating the task, `install/acl.rs` inspects the owner and DACL of the install directory and executable. The folder is assigned `Administrators` as owner with a protected DACL, and installation fails if any non-privileged principal (`Everyone`, `Users`, `Authenticated Users`, `Interactive`, or the current unelevated user) has write access.
- **Native COM task registration:** creates, triggers, and deletes the task in memory via `ITaskService` COM interfaces, without temporary XML files on disk or `schtasks.exe` subprocesses.
- **Anti-TOCTOU self-copy:** reads its own executable bytes safely before writing the installed binary.

### User file boundary (`src/userfile.rs`)

Everything `wintop` reads or writes in user-controlled locations (`%APPDATA%\wintop\config.toml`, `wintop-debug.log`, Start menu shortcut, and portable `config.toml`) goes through `UserDir`:

- Rejects symbolic links, NTFS junctions, reparse points, hardlinks, UNC/remote paths, and path traversal characters (`:`, `\0`, `..`).
- Verifies final path canonicalization and directory ownership before reading or writing.
- Writes updates atomically by handle so an unelevated process cannot race a symlink swap to overwrite system files.
- Limits `config.toml` size to 64 KiB and never executes strings read from configuration.

### IPC and shared memory hardening

- **Single-instance mutex (`src/instance.rs`):** created inside a private namespace (`wintop\instance_s<session>`) bounded by the `Administrators` SID so unelevated processes cannot squat the mutex to deny launch.
- **RTSS Shared Memory (`src/shm.rs`):** mapped `FILE_MAP_READ` only, rejects file-backed sections (preventing `EXCEPTION_IN_PAGE_ERROR` SEH faults), checks view bounds via `VirtualQuery`, and never casts raw memory directly to Rust structs.
- **RTSS named pipe:** created with `FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS`, medium-integrity label, and a DACL granting `GENERIC_READ | GENERIC_WRITE` to the user SID without `WRITE_DAC` or `WRITE_OWNER`. Unknown app indices are bounded (max 8 queues × 4096 frames).
- **PawnIO PCI lock:** synchronizes AMD SMN reads with the `Global\Access_PCI` mutex (shared convention with HWiNFO and LibreHardwareMonitor) created with an explicit DACL allowing authenticated monitors to cooperate.

### Cryptographically verified auto-updater (`src/update.rs`)

- Queries the HTTP redirect of `github.com/Guilherme-Weber/wintop/releases/latest` over HTTPS via WinHTTP (strict host allowlist, short timeouts, no cookies).
- Downloads the release `.zip` and `.zip.sig` into memory (64 MiB cap) and verifies the **Ed25519 signature** (`ed25519-dalek`) against the public key embedded in `src/update.rs` before inspecting or unpacking any ZIP entry (`VerifiedZip` typestate).
- Rejects downgrades, version mismatches between the announced tag and the ZIP root directory, path traversal (`..`, `\`, `:`), duplicate entries, and non-PE executables.
- Extracts only `wintop.exe` and the known files in `modules/`, swaps them atomically, and relaunches cleanly.

## Architecture decisions

Decisions that architecture reviews should not reopen without their stated trigger live in
[`docs/adr/`](adr/README.md), one record each, with the trigger for revisiting it: the disk
lifecycle (0001), FPS from ETW (0002), elevation (0003), anticheat-safe process access (0004),
the English translation key (0005), disk activity from `IOCTL_DISK_PERFORMANCE` (0006), the
PawnIO modules (0007) and the in-tree fuzz harness (0008).
