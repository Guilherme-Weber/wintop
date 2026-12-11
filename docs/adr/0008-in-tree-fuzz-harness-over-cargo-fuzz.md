# ADR 0008: Keep the in-tree fuzz harness; no move to cargo-fuzz for now

- **Status:** accepted
- **Date:** 2026-12-11

## Context

The parsers of external data are fuzzed by an in-tree harness, `src/fuzz.rs`: a SplitMix64
generator, mutations of valid seeds (bit flips, edge values in 2, 4 and 8-byte fields, small
steps on counts and offsets, copied chunks, truncation, extension and removal) and 18 `fuzz_*`
tests next to the parsers they exercise. The tests run in every `cargo test` (20
thousand iterations each, fixed seed) and once a week in `fuzz.yml` (2 million iterations each,
the run id as the seed, `fuzz` profile with overflow checks and `debug_assert` on). A failure
prints the target, the seed, the iteration and the input in hex.

The development methodology suggests `cargo-fuzz` (libFuzzer) for parsers: coverage-guided
mutation, AddressSanitizer and a corpus whose crash inputs become regression tests.
compact-runner uses it. The question was whether wintop should move to it, keeping the current
seeds.

Evidence gathered on 2026-12-11 with `cargo llvm-cov --lib -- fuzz_` (only the 18 fuzz tests,
3.9 s), counting the regions of each parser that the harness reaches:

| Parser | Input comes from | Regions hit |
| --- | --- | --- |
| `cpu::parse_topology_info` | `GetLogicalProcessorInformationEx` | 52/56 |
| `cpu::parse_logical`, `per_logical_parsed` | `NtQuerySystemInformation` | 8/8, 11/12 |
| `disk::parse_perf`, `parse_extents` | `IOCTL_DISK_PERFORMANCE`, volume extents | 29/29, 8/8 |
| `memory::parse_smbios_memory` | SMBIOS firmware table | 112/124 |
| `memory::parse_pagefiles` | `NtQuerySystemInformation` | 39/43 |
| `procs::parse` | `NtQuerySystemInformation` process list | 63/79 |
| `gpu_engine::parse_engine` | PDH instance names | 15/15 |
| `vram::parse_instance` | PDH instance names | 9/9 |
| `update::parse_version`, `unpack` | GitHub release JSON, release ZIP | 15/16, 41/43 |
| `theme::parse_hex` | user configuration | 11/12 |

The RTSS Shared Memory reader (`read_apps_at`), the pipe decoder (`decode_records`), the ETW
classifier (`classify`) and the NVMe/SMART temperature parsers (`native_temp`, `smart_temp`) are
fuzzed through test-only instances (a fixed clock, a test callback), so the production instances
show 0 regions in that report while the code is exercised. The parsers the harness does not reach
take typed Windows structures or short OS strings rather than raw bytes (`power::decode_power`,
`amd_gpu::parse_pnp_pci`, `amd_gpu::decode_adl_throttle`, `disk_temp::parse_predict`); unit tests
cover them.

## Decision

Keep the in-tree harness. Do not add `cargo-fuzz` now.

- The parsers are safe Rust (`#![deny(unsafe_code)]` outside the Win32 adapters, enforced by
  the compiler since 2026-12-11), so AddressSanitizer would mostly watch the standard library. The
  bugs fuzzing can still find here are panics, overflows and broken invariants, which the
  harness checks with overflow checks on.
- The reached parsers already sit at 90 to 100% of their regions without coverage guidance:
  their inputs are short, fixed-layout records, where mutation of valid seeds goes deep.
- The harness needs no nightly toolchain, no second `Cargo.lock` and no `fuzz/` crate, and it
  runs in every `cargo test` and on the stable CI image; cargo-fuzz on Windows needs nightly and
  MSVC ASan, and a panic exits through `__fastfail` unless each target installs a crash hook
  (learned in compact-runner).
- A failure is reproducible from the printed seed and input, and a fixed input becomes a unit
  test next to the parser, which is what a cargo-fuzz corpus entry would become anyway.

## Consequences

- No coverage-guided exploration: a branch that needs a specific multi-byte value to open
  (a magic number, a checksum) is found only if a seed or an edge value already carries it. New
  targets must ship seeds that open those branches, as `fuzz_shared_memory` does with the RTSS
  signature.
- A new parser of external bytes gets a `fuzz_*` test calling `crate::fuzz::run` or `run_text`
  (CONTRIBUTING.md, "Rules").
- The parsers listed above as not reached stay covered by unit tests; add a fuzz test to one when
  it starts reading raw bytes.

## When to revisit

Reopen this decision when a parser of external data gains `unsafe` code, when a crash in the
field comes from an input the harness should have produced, when a parser grows a checksum or a
variable-length format that mutation of seeds cannot get past, or when cargo-fuzz runs on the
stable toolchain on Windows.
