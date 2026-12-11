# ADR 0006: Disk activity from IOCTL_DISK_PERFORMANCE, not PDH

- **Status:** accepted
- **Date:** 2026-11-20 (recorded 2026-12-11)

## Context

The first disk collector read `\PhysicalDisk(*)` through PDH, like Task Manager. Loading that
PDH provider raised wintop's private memory from about 26 MB to about 81 MB, against an internal
target of 25 MB and a CPU budget below 1% with the terminal.

## Decision

Disk activity, read/write rates, response time, IOPS and queue come from
`IOCTL_DISK_PERFORMANCE` on each physical disk, the same source the PDH provider reads. Measured
against PDH under a `winsat` load, the readings differ by less than 0.03% (`docs/benchmarks.md`).

## Consequences

- Private memory dropped from ~81 MB to ~26.6 MB.
- wintop computes the rates itself from the raw counters, and a disk without the IOCTL needs a
  neutral state.

## When to revisit

Reopen if `IOCTL_DISK_PERFORMANCE` stops matching Task Manager on a supported Windows version,
or if the PDH provider's memory cost drops.
