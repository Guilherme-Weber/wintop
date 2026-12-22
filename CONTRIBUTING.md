# Contributing

Thanks for your interest in `wintop`. This file covers the workflow, the commands and the rules a change must follow. The design is in [docs/architecture.md](docs/architecture.md), the decisions behind it in [docs/adr/](docs/adr/README.md), the metric inventory in [docs/metrics.md](docs/metrics.md) and the domain terms in [GLOSSARY.md](GLOSSARY.md).

Security issues go through private reporting, never a public issue: see [SECURITY.md](SECURITY.md).

## Setup

Windows 10 or 11, x64. The Rust toolchain is pinned in [rust-toolchain.toml](rust-toolchain.toml); the scripts in `scripts/` need PowerShell 7 (`pwsh`).

```powershell
git clone https://github.com/Guilherme-Weber/wintop
cd wintop
rustup toolchain install               # the pinned toolchain and its components
git config core.hooksPath .githooks    # once per clone: control-character check before each commit
cargo test --locked                    # no elevation prompt
```

The unit tests live in the library, so they do not trigger the elevation prompt: the `requireAdministrator` manifest is only on the `wintop` binary. The binary itself, the probes in `examples/` and the hardware tests need an elevated terminal.

## Before every commit

```powershell
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo audit
```

CI runs the same checks, plus coverage, the release package and the control-character check. For a change in behavior, also run the regression script against the previous release (elevated PowerShell 7, wintop closed or `-RestartInstalled`) and explain any difference in the pull request:

```powershell
pwsh -File scripts/regression.ps1                   # --check, --json and TUI usage vs the latest tag
pwsh -File scripts/regression.ps1 -RestartInstalled # same, closing and reopening an open installed wintop
```

## Other test commands

```powershell
$env:PROPTEST_CASES = 5000; cargo test properties    # longer property-test pass
$env:WINTOP_FUZZ_ITERS = 2000000; cargo test --profile fuzz --locked fuzz_   # long fuzz of the parsers
# The parsers under Miri (weekly in miri.yml; rustup component add miri rust-src --toolchain nightly-2026-12-10):
$env:MIRIFLAGS = '-Zmiri-env-set=WINTOP_FUZZ_ITERS=50'; cargo +nightly-2026-12-10 miri test --locked --lib -- fuzz_ u64_bytes
$env:INSTA_UPDATE = 'always'; cargo test ui::         # rewrite the TUI snapshots after a visual change
# Hardware and known-load tests (elevated terminal, one engine at a time):
cargo test --release -- --ignored --test-threads=1
# End to end with known FPS, frametime and VRAM (RTSS open, elevated terminal):
cargo build --release --example fps_probe
cargo test --release probe_ -- --ignored --test-threads=1 --nocapture
# Probes of each source (elevated terminal):
cargo run --example spike_pawnio
cargo run --example spike_discos
cargo run --example spike_nvml
cargo run --example spike_rtss 30                     # open a game while it runs
pwsh -File scripts/check-deps.ps1                    # pre-release supply-chain and version audit
pwsh -File scripts/screenshots.ps1                   # docs/images from the test fixtures
pwsh -File scripts/package.ps1 -NoSetup              # dist\ zip + .sha256 + notes.md
```

A hardware test whose source is missing (RTSS closed, `fps_probe` not built) fails, because a skipped test would be reported as passed. `WINTOP_SKIP_MISSING_SOURCES=1` skips it on purpose.

## Rules for a change

- **Architecture rules are compiler checks.** `unsafe` only in the modules that call Win32 (`#![deny(unsafe_code)]`; each of those modules carries `#[expect(unsafe_code, reason = "...")]`, and each block a `// SAFETY:` comment). `clippy.toml` (`disallowed-methods`) blocks localized PDH counters, Shared Memory outside `shm`, `LoadLibrary*`, direct registry reads, `OpenProcess`, `ReadProcessMemory` and `CreateToolhelp32Snapshot`; its message says what to use. An authorized exception carries `#[expect(..., reason = "...")]`, never `allow` (clippy `allow_attributes` and `allow_attributes_without_reason`).
- **Anticheat safety.** Never open the active game or a process with the RTSS hook for reading; processes are listed through `SystemProcessInformation` without opening any. Reading the modules of a process happens only on demand.
- **Every metric is shown.** A metric without data is a visible failure with its cause; only the neutral states listed in [docs/metrics.md](docs/metrics.md) may stay empty. A new metric is declared in `src/catalog.rs`, so `--check`, `--json`, the debug log and the footer follow.
- **Performance promises are tests.** "No allocation" claims use the counting allocator (`crate::alloc_count::allocations`); CPU and memory are compared with the previous release by the regression script (at most 25% more CPU and 2 MB more private memory).
- **Interface text in English and pt-BR.** English text is the translation key; add the pt-BR entry to `PT_BR` in `src/i18n.rs`. `ui::tests::pt_br_sem_texto_esquecido` draws the screens in pt-BR and fails on a text without a translation.
- **Tests with the change.** A unit test for the case you fixed or added; a property test (`proptest`, in the module's `properties` block) when the logic is pure and has an invariant; a `fuzz_*` test with valid seeds for a parser of external data (`src/fuzz.rs`; [ADR 0008](docs/adr/0008-in-tree-fuzz-harness-over-cargo-fuzz.md) says why it is not cargo-fuzz).
- **Documentation in the same commit.** A behavior change updates `README.md`, `README.pt-BR.md` and the file in `docs/` that owns the topic; a difference from the Task Manager or another reference goes into [docs/divergences.md](docs/divergences.md).
- **Changelog in both languages.** Add the entry under `[Unreleased]` in `CHANGELOG.md` and under `[Não lançado]` in `CHANGELOG.pt-BR.md`, written for users.
- **Dependencies.** Only versions published at least 7 days ago: `cargo update` enforces it through `.cargo/config.toml`. Update one package at a time (`cargo update -p <crate>`) and check the `Cargo.lock` diff (a full `cargo update` downgrades entries newer than the window). `cargo audit` allows no warning (yanked, unmaintained or unsound crates fail).
- **Decisions on record.** A change that goes against an [architecture decision record](docs/adr/README.md) needs its trigger to have fired and a new record that supersedes the old one; an accepted record is not edited.
- **English in the repository.** Code, comments, commit messages and docs are in American English; user-facing text also has its pt-BR version. Older Portuguese comments and test names are translated when their file is touched.

## Commits and pull requests

- [Conventional Commits](https://www.conventionalcommits.org/): `type(scope): summary` with `feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `build`, `ci` or `chore`; imperative summary, no final period. The body says why, and what was checked (tests, measurements).
- One logical change per commit, on a branch; open a pull request against `main`, merged with a merge commit.
- Release tags (`v*`) are immutable (a repository ruleset blocks deleting or moving them): a problem found after a tag is fixed in the next patch version.

## Release

0. Run `pwsh -File scripts/check-deps.ps1` (`cargo audit`, eligible `Cargo.lock` updates outside the 7-day cooldown via `cargo update -p`, Rust toolchain, pinned Windows Terminal / PawnIO / Inno Setup, CI tools and SHA-pinned Actions; any third-party binary bump requires its security and compatibility audit first).
1. Bump `version` in `Cargo.toml` and `wintop.exe.manifest`; `cargo update -w`; rewrite the snapshots (`INSTA_UPDATE=always cargo test ui::`).
2. `[Unreleased]` / `[Não lançado]` become `[x.y.z] - date` in both changelogs (`package.ps1 -RequireNotes` fails without them); README files, `docs/benchmarks.md` (exe size, test count) and the screenshots (`scripts/screenshots.ps1`, after the bump) updated.
3. `scripts/regression.ps1` against the previous tag; explain any difference.
4. One release commit `chore(release): x.y.z`, pull request, CI green, merge.
5. Dry run without a tag: `gh workflow run release.yml` (package and signature).
6. Annotated tag `git tag -a vx.y.z -m "wintop x.y.z"` on the merged commit and push it: `release.yml` builds from a clean checkout, attests the zip, the exe and the installer, and creates a draft release with the notes of `CHANGELOG.md`.
7. Check the hashes and `gh attestation verify`, then publish the draft.
