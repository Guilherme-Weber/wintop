# ADR 0007: PawnIO modules are separate LGPL files, loaded by absolute path

- **Status:** accepted
- **Date:** 2026-11-20 (recorded 2026-12-11)

## Context

CPU temperature and package power need a kernel driver. wintop is MIT-licensed and must not
ship its own driver. PawnIO is a signed driver that runs small modules; the official modules
for AMD (`AMDFamily17.bin`) and Intel (`IntelMSR.bin`) are LGPL-2.1.

## Decision

- The modules ship as separate files in `modules/`, with the LGPL license and their source code
  (`modules/source/`), never embedded in `wintop.exe`. `package.ps1` checks their SHA-256
  against `modules/README.md`.
- At runtime the module is read from `<exe folder>\modules\` through `userfile` (no links, no
  hardlinks, size limit), and `PawnIOLib.dll` is loaded by the absolute path of the PawnIO
  installation from HKLM, never by the default DLL search.
- PawnIO itself is installed by the user or by the installer (pinned official release, SHA-256
  checked).

## Consequences

- The license boundary stays clear: replacing the module does not need wintop's source.
- An auto-update from 1.4.4 or earlier did not copy a module added later; the release notes said
  so (1.4.5).

## When to revisit

Reopen if Windows exposes CPU temperature and power without a driver, or if the module license
changes.
