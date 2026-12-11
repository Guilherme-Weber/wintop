# ADR 0003: Always elevated; the manifest is on the binary only

- **Status:** accepted
- **Date:** 2026-11-20 (recorded 2026-12-11)

## Context

Part of the inventory in `docs/metrics.md` needs administrator rights: the PawnIO driver (CPU
temperature and power), SMART of SATA disks, the ETW real-time session for the game frames and the CPU time of
elevated processes. The user requires that wintop, once open, shows every metric; a missing one
is a failure. Asking for elevation only when needed would leave the main screen half empty.

## Decision

- `wintop.exe` always runs elevated: its manifest asks for `requireAdministrator`.
- The manifest is linked into the `wintop` binary only (`build.rs`). The code lives in the
  library (`src/lib.rs`), and `[[bin]] test = false`, so `cargo test` runs the unit tests in a
  regular terminal; the probes in `examples/` need an elevated terminal for what they touch, not
  because of a manifest.
- The installed copy opens through a scheduled task from the Start menu shortcut, so the user
  does not see a UAC prompt each time; that shortcut is only created for an executable in
  `C:\Program Files\wintop` with a safe ACL.
- Being elevated makes wintop an attack target, so the process is hardened: DLLs only from
  System32 (`SetDefaultDllDirectories`, `/DEPENDENTLOADFLAG:0x800`), absolute paths, registry
  paths without expansion, user files through `userfile` (no links, final path checked).

## Consequences

- The binary cannot be run unelevated for tests; `__COMPAT_LAYER=RunAsInvoker` is used for
  `--version` in `package.ps1`.
- The regression script and the soak script need an elevated PowerShell.

## When to revisit

Reopen if every elevated source gets an unelevated equivalent, or if the user accepts a reduced
mode without elevation.
