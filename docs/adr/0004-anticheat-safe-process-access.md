# ADR 0004: Anticheat-safe process access

- **Status:** accepted
- **Date:** 2026-11-20; affinity and priority on games allowed 2026-12-11 (recorded 2026-12-11)

## Context

wintop runs next to games protected by anticheats. Opening a game process with read access, or
reading its memory, looks like a cheat and can get the user banned. The Processes and GPU tabs
still need a list of every process and, on demand, the GPU runtimes a process loaded.

## Decision

- Processes are listed through `NtQuerySystemInformation(SystemProcessInformation)`: no process
  is opened for the continuous listing.
- `OpenProcess`, `ReadProcessMemory` and `CreateToolhelp32Snapshot` are blocked by
  `clippy.toml`; each authorized call carries an `expect` with its reason.
- Reading the modules of a process (GPU runtimes) only happens on demand (`Enter`), never on
  the active game or a PID with the RTSS hook, and the PID identity is checked again right
  before. Access denied shows as `protected`.
- Affinity (`a`) and priority (`n`) open the process only with
  `PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION`, the access Task Manager uses,
  without reading memory. At the user's request (2026-12-11) this is allowed on games and 3D
  apps with the RTSS hook; critical system processes stay blocked.

## Consequences

- Some details (command line, loaded modules of a game) are never shown.
- A new API that touches another process must go through the lint and this rule.

## When to revisit

Reopen if an anticheat starts flagging the limited set-information access, or if the user wants a
detail that needs reading another process's memory.
