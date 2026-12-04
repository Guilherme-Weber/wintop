# ADR 0001: Disk lifecycle stays where it is; no wider device seam for now

- **Status:** accepted
- **Date:** 2026-12-03

## Context

An architecture review (deepening opportunities) proposed moving the physical disk lifecycle
into one module behind a wider "disk device" seam, shared by the fast collector
(`src/collect/disk.rs`, `DiskCollector`) and the slow one (`src/collect/disk_temp.rs`). The
lifecycle covers discovery, sleep, lost disks, USB identity and rediscovery. The goal was to make
scenarios such as "USB stick swapped on the same number" or "HDD wakes up" testable without
hardware.

Reading the code showed:

- `disk::refresh` is small: it drops lost disks and adds new numbers.
- The logic that has had bugs (identity by model, "still alive", re-read after sleep) already
  sits behind the `DiskTempIo` seam, which has two adapters (`WinDiskTempIo` and the test
  `FakeDiskIo`).
- What remains untested is the fast-thread side (`DiskCollector::read`). That side was validated
  on real hardware on 2026-12-01 (three USB sticks) and 2026-12-02 (HDD spin-down: no wake-up,
  correct values after waking).

## Decision

Keep the current structure. Do not widen the seam or move the lifecycle into a shared module.

The deletion test was inconclusive. Widening the seam would spread I/O plumbing through
security-sensitive code (handles, IOCTLs, `GetDevicePowerState` before any read) without
covering a known bug. The project rules that constrain this area still hold: separate fast and
slow threads, a 2 s floor on the slow thread, and never waking a sleeping HDD.

## Consequences

- Fast-thread disk lifecycle stays covered by hardware tests (`#[ignore]`) and live validation,
  not by fake-driven unit tests.
- Future architecture reviews should not re-propose this change unless the trigger below fires.

## When to revisit

Reopen this decision when a lifecycle bug shows up on the fast-thread side
(`DiskCollector::read`, `Inventory::check_alive`, `disk::refresh`), or when a new disk class
(for example Thunderbolt or NVMe-oF enclosures) needs identity rules beyond number and model.
