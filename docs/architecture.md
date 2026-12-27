# Architecture and security model

`wintop` is a single native Windows executable written in Rust (edition 2024). It separates hardware collection from terminal rendering across three worker threads and enforces strict boundaries because the process runs elevated.

## Threading and data flow

```mermaid
flowchart LR
    subgraph Engine["Collection Engine (src/engine.rs)"]
        Fast["Fast thread (1 s default, 100 ms–10 s)\nCPU, PawnIO, RAM, Disk I/O, Net, NVML (incl. thermal margin), GPU engines"]
        Slow["Slow thread (>= 2 s)\nNVML PCIe, Disk temps/SMART, Processes*, Socket tables*, GPU Procs*"]
        Rtss["RTSS / ETW thread (250 ms game / 1 s idle)\nETW DXGI Present_Start/Stop + Reflex PCL, RTSS Pipe, RTSS SHM v2"]
    end

    Shared["Arc snapshots + sequence numbers\n(Mutex + Condvar)"]
    UI["Main UI thread (src/ui/)\nratatui renderer + event loop\nEvents log, graph rings"]
    Config["Async config saver\n(toml_edit + userfile)"]

    Fast --> Shared
    Slow --> Shared
    Rtss --> Shared
    Shared --> UI
    UI -->|"+/-, View (tab, network and Conns columns), rtss_ignored"| Engine
    UI -->|"F2 Options and key changes"| Config
```

*\*Processes (`SystemFullProcessInformation`, class 148, falling back to `SystemProcessInformation` when not elevated) and per-process GPU engine counters run on the slow thread only when the **Processes** or **GPU** tab is active. The socket tables behind the optional `Conns` column (`GetExtendedTcpTable` / `GetExtendedUdpTable`) are read only while that column is on screen, and the ETW session behind the `Net in` / `Net out` columns (`src/collect/net_trace.rs`) runs only while they are. The UI sends what is visible as `View { procs, gpu, conns, net, full_procs }`; when one of them turns on, the engine sends an immediate wake signal (`kick`) so the view populates without waiting for the next slow tick. Nothing in it counts as visible while the screen is paused, or while the window is minimized without a detail panel open.*

### Key design choices

- **Isolated collectors:** every collector call runs inside `std::panic::catch_unwind` (with `panic = "unwind"` in `[profile.release]`). A panic in one collector turns that metric red with the failure reason instead of crashing the interface.
- **Zero-copy snapshot publishing:** threads publish immutable `Arc<Fast>`, `Arc<Slow>`, and `Arc<Fps>` snapshots paired with monotonic sequence numbers. The UI thread only pulls what changed.
- **One metric catalogue:** `src/catalog.rs` walks every snapshot once, declaring each metric with a stable key (`memory.standby`, `disk.3.free`), a label, and a lazy formatter. `--check`, `--check --json`, the debug log, and the footer failure count all consume that walk, so a metric added there cannot be missing from any of them. Terms are defined in [`GLOSSARY.md`](../GLOSSARY.md).
- **Derived views stay on the UI thread:** the **Events** tab (`src/ui/view/events_tab.rs`) records transitions (GPU throttling, temperature alerts, game start and stop, FPS drops, SMART predicted failure, low disk space) from the snapshots the UI already receives, in a 200-entry ring, without any extra collection. The Overview graphs keep a fine ring per series plus a 5 s coarse ring (180 buckets, 15 min) with max pooling, so the `1 min`, `5 min` and `15 min` windows (`w`) work at any refresh interval.
- **Settings in one place:** the `F2` Options menu and the single-key toggles change `config::Prefs`, the one value that both `Config` and the interface state hold; `controller::derive_effects` turns each change into effects (engine interval, `View`, theme, language) and a save through `config::Store`, which keeps the comments of `config.toml` and coalesces writes on its own thread. A `config.toml` edited by hand is reloaded by modification time, and `apply_config` re-sends the engine, theme, language and `View` effects.
- **One owner of the frame:** the images are not in `ratatui`'s buffer, so `ui::present::Presenter` keeps which ones are on screen and decides when they stay, which to send again, which cells to erase and when to clear the screen; the event loop only says what changed. The property test `every_frame_matches_a_first_frame` applies the real output (text and images) to a simulated screen and compares any sequence of transitions with a first frame.
- **Partial image updates:** the terminal repaints a whole screen row for every row a Sixel image touches, so `sixel::Encoder` remembers what each graph and bar left on screen (`Drawn`) and sends only the text rows or columns whose pixels can differ. The property test `partial_updates_match_full_images` replays the updates on a simulated screen and compares it, pixel by pixel, with the whole images.
- **Single NVML instance:** `nvml.dll` is initialized once and shared between the fast thread (utilization, clocks, power, fans, memory) and the slow thread (PCIe TX/RX throughput, which costs ~23 ms per call). The two most expensive reads of the fast thread are spaced out: fan speeds every 2 s, and the thermal margin when the core temperature changes or after 5 s.
- **Event-driven shutdown and sleep:** threads block on a `Condvar` (or `WaitForSingleObject` / overlapped I/O event for the RTSS named pipe) rather than polling. Changing the refresh interval with `+` or `-` takes effect immediately, and `Ctrl+C` or closing the console window stops the engine cleanly.
- **No external background bloat:** `wintop` replaces Task Manager and MSI Afterburner without bundling drivers inside its binary. CPU sensors use the signed external PawnIO driver (`modules/*.bin` kept as separate LGPL-2.1 files), and game identification uses RTSS if installed while frame timing uses Windows ETW (`DXGI` + NVIDIA Reflex `PCLStatsTraceLoggingProvider`) first.

## Frame timing pipeline

When a 3D game is in focus, `wintop` resolves frame metrics through a three-tier fallback chain:

1. **ETW real-time session (`wintop-fps-s<session>`):** subscribes to DXGI `Present_Start` (event 42) and `Present_Stop` (event 43) filtered by the active game's PID, plus NVIDIA `PCLStatsTraceLoggingProvider` (`SIMULATION_START`, `PRESENT_END` and `NUM_PRESENTS_IN_BATCH`) and the cross-vendor `Intel-PresentMon` provider (`PresentFrameType`, `FlipFrameType`, and `AppSimulationStart` for AMD FSR FG, Intel XeSS-FG, AMD AFMF, and DLSS). Works even when the game started before `wintop`, covers D3D10, D3D11, and D3D12, and shows `ETW: exact`.
2. **RTSS frametime named pipe (`\\.\pipe\RTSS_Frametime`):** 8 overlapped pipe instances receiving per-frame `{dwApp, dwFrametime}` records from the RTSS hook. Used for APIs without DXGI ETW presents (Vulkan, OpenGL, D3D9) when `wintop` opened before the game, labeled `pipe: exact`.
3. **RTSS Shared Memory v2 (`RTSSSharedMemoryV2`):** sampled every 250 ms as a fallback when neither ETW nor the pipe delivers frames (for example, a Vulkan game opened before `wintop`), labeled `approx.`.

From the same ETW events `wintop` derives, per 1 s window, **CPU busy / CPU wait** (busy: from the previous `Present_Stop` to the next `Present_Start`; wait: the time inside `IDXGISwapChain::Present`, from `Present_Start` to `Present_Stop`; paired per thread, following the PresentMon definitions; with frame generation the swap chain also presents the generated frames, so busy and wait come instead from the game's own Reflex PCL `PRESENT_START`/`PRESENT_END` markers, one pair per real frame, and are hidden when the game has frame generation without them) and an **approximate render latency** (Reflex PCL `SIMULATION_START` to `PRESENT_END`, matched by `FrameID`; labeled `approx.` because display scanout is not included).

`wintop` computes 1% and 0.1% lows internally over a 60-second sliding window per game in $O(n)$ without per-tick allocation, because RTSS only populates its built-in low fields in benchmark recording mode.

## Anticheat safety rules

Games with kernel anticheats monitor external processes that open handles to the game executable. `wintop` enforces these rules (ADR 0004):

- **Process listing never opens process handles:** the **Processes** tab and game RAM metric read `NtQuerySystemInformation(SystemFullProcessInformation)` (class 148: user SID, package name and real disk counters as well; `SystemProcessInformation` when not elevated) in a single kernel call. User SIDs are resolved with `LookupAccountSidW` through a cache of up to 256 entries.
- **Process Detail without handles:** the image path (`o` opens it in Explorer) comes from `SystemProcessIdInformation`, and the per-process TCP/UDP sockets (and the `Conns` column) from the owner-PID tables of `GetExtendedTcpTable` / `GetExtendedUdpTable`; none of them opens the process.
- **ETW sessions stopped by name:** another program can stop a `wintop` session, and Windows then gives its number to the next session started. `wintop` never stops a session by handle and stops using the handle once its consumer thread has ended; the FPS then falls back to RTSS and the network columns show the failure.
- **Network per process without handles:** the kernel's own `Microsoft-Windows-Kernel-Network` events carry the owning PID; `wintop` adds the bytes up on the ETW consumer thread and swaps one small map per reading.
- **Command line only on demand:** `c` in Process Detail opens the process with `PROCESS_QUERY_LIMITED_INFORMATION` (never `PROCESS_VM_READ`) and reads `ProcessCommandLineInformation`, after checking the PID identity; it refuses the active game, any PID hooked by RTSS and processes started less than 5 s ago.
- **No module inspection on games:** pressing `Enter` on the **GPU** tab inspects loaded GPU runtime DLLs via Toolhelp snapshots on demand, but `wintop` explicitly refuses to inspect the active game PID or any PID hooked by RTSS (`skipped: 3D app hooked by RTSS`), and revalidates the PID identity and RTSS Shared Memory immediately before opening the snapshot.

## Security model for an elevated process

Because `wintop.exe` carries a `requireAdministrator` manifest, and `wintop --install` allows any unelevated process in the user session to trigger the elevated scheduled task without a UAC prompt, `wintop` treats every user-writable path, IPC channel, and downloaded byte as untrusted input.

### Binary and DLL loading

- **Static imports:** `build.rs` passes `/DEPENDENTLOADFLAG:0x800` to the MSVC linker so Windows resolves static DLL imports strictly from `System32` before `main` runs.
- **Dynamic DLLs:** `win::harden_dll_search()` calls `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`. `nvml.dll` is loaded by absolute path from `GetSystemDirectoryW`, and `PawnIOLib.dll` is loaded from its registry `InstallLocation` after verifying it is a local absolute path (`RRF_NOEXPAND`, no environment variable expansion) inside a protected directory tree.
- **PawnIO modules:** `read_module_safe` reads `.bin` files from `<exe_dir>\modules\` while rejecting reparse points, hardlinks, and non-local paths.

### No-UAC installation (`src/install/`) and portable Windows Terminal (`src/terminal.rs`)

`wintop --install` configures a scheduled task (`wintop`) running with highest privileges for the interactive user logon, triggered by a Start menu shortcut, hosting the TUI inside a hardened, trimmed portable copy of Windows Terminal (`terminal\`, ADR 0009):

- **Protected install directory only:** refuses to install anywhere other than `<Program Files>\wintop`.
- **ACL whitelist verification:** before creating the task, `install/acl.rs` inspects the owner and DACL of the entire install tree (`wintop.exe`, `modules\`, `terminal\`, and `terminal\settings\`). The folder is assigned `Administrators` as owner with a protected DACL, and installation fails if any non-privileged principal (`Everyone`, `Users`, `Authenticated Users`, `Interactive`, or the current unelevated user) has write access.
- **Hardened elevated host window:** `scripts/package.ps1` verifies the pinned official Windows Terminal ZIP by SHA-256 and Microsoft Authenticode signature and stages only the 16 required files — omitting `Microsoft.Terminal.Settings.Editor.dll` (fail-closed if Settings UI is ever triggered), `elevate-shim.exe`, `WindowsTerminalShellExt.dll`, and `wt.exe`. The scheduled task launches `terminal\WindowsTerminal.exe` directly with `-w new --title wintop --suppressApplicationTitle -- "<Program Files>\wintop\wintop.exe"` (so launch never depends on `defaultProfile` or user-writable `%LOCALAPPDATA%` JSON Fragments, and `MultipleInstancesPolicy = IgnoreNew` stays effective); the default profile, used only by a terminal started on its own and unelevated, runs the `wintop` task instead of the elevated exe, and `install::repair_taskbar_pins` rewrites taskbar pins of the bare terminal as the Start menu shortcut. `terminal\settings\settings.json` is regenerated from code with tabs, URL auto-detection, right-click context menu, dynamic profile sources, and all 45 escape-capable keybindings disabled. On TUI startup, `terminal::portable_host()` verifies the parent PID's kernel image path (zero handles), deletes `0x1000` (`Settings`) from `GetSystemMenu`, applies `start_maximized` via `ShowWindowAsync`, and excludes the parent PID from RTSS/ETW game detection.
- **Native COM task registration:** creates, triggers, and deletes the task in memory via `ITaskService` COM interfaces, without temporary XML files on disk or `schtasks.exe` subprocesses.
- **Anti-TOCTOU self-copy:** reads its own executable, PawnIO modules, and allowlisted `terminal\` files into memory via `UserDir` before writing the installed tree.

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
- Extracts only `wintop.exe`, the known files in `modules/`, and the closed 16-file allowlist in `terminal/` (rejecting disallowed binaries such as `Microsoft.Terminal.Settings.Editor.dll` and regenerating `settings/settings.json` from code), swaps them atomically (skipping terminal binary rewrites when `VERSION` matches), migrates pre-1.8 scheduled tasks, and relaunches cleanly.

## Architecture decisions

Decisions that architecture reviews should not reopen without their stated trigger live in
[`docs/adr/`](adr/README.md), one record each, with the trigger for revisiting it: the disk
lifecycle (0001), FPS from ETW (0002), elevation (0003), anticheat-safe process access (0004),
the English translation key (0005), disk activity from `IOCTL_DISK_PERFORMANCE` (0006), the
PawnIO modules (0007), the in-tree fuzz harness (0008), and the hardened portable Windows
Terminal (0009).
