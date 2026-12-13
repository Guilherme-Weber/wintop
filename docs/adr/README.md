# Architecture decision records

Decisions that shape wintop and would be expensive to reverse, with the context they were made
in and the trigger for reopening them. An accepted record is not edited; a new record supersedes
it and says so in its status line. Records 0002 to 0007 were written on 2026-12-11 for decisions
taken earlier; each gives the date the decision was taken.

| Record | Decision |
| --- | --- |
| [0001](0001-disk-lifecycle-stays-behind-the-temperature-seam.md) | Disk lifecycle stays where it is; no wider device seam |
| [0002](0002-fps-from-etw-with-rtss-kept.md) | FPS from ETW; RTSS stays to pick the game and as a fallback |
| [0003](0003-always-elevated-manifest-on-the-binary-only.md) | Always elevated; the manifest is on the binary only |
| [0004](0004-anticheat-safe-process-access.md) | Anticheat-safe process access |
| [0005](0005-english-text-as-translation-key.md) | English interface text is the translation key; pt-BR is a table |
| [0006](0006-disk-activity-from-ioctl-disk-performance.md) | Disk activity from `IOCTL_DISK_PERFORMANCE`, not PDH |
| [0007](0007-pawnio-modules-as-separate-lgpl-files.md) | PawnIO modules are separate LGPL files, loaded by absolute path |
| [0008](0008-in-tree-fuzz-harness-over-cargo-fuzz.md) | Keep the in-tree fuzz harness; no move to cargo-fuzz for now |
| [0009](0009-portable-windows-terminal.md) | Ship a hardened portable Windows Terminal instead of `conhost` |

New record: copy the headings of an existing one, take the next number, and add it to this table.
