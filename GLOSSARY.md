# Glossary

Domain terms used in the code and the architecture notes. Names in `code` are the Rust
identifiers.

## Collection

- **Snapshot**: one immutable result of a collection thread: `Fast` (fast thread), `Slow` (slow
  thread) or `Fps` (RTSS/ETW thread). The interface only reads snapshots.
- **Source**: one block inside a snapshot, collected as a unit (`cpu`, `memory`, `disks`,
  `gpus`). When the whole source fails, every metric in it is missing with the same cause.
- **Device**: one disk, network adapter, GPU or game inside a source.
- **Metric** (`Metric<T>`): one value with its state: a value, or `Missing`.
- **Missing** (`Missing`): why a metric has no value. **Neutral** is an expected state listed in
  `docs/metrics.md` (for example "disconnected" or "asleep"); **Fail** is a failure of the
  source, shown in red with its cause (`Reason`).

## Metric catalogue

- **Metric catalogue** (`src/catalog.rs`): the single walk over the snapshots. Each metric is
  declared there once, with its key, label and formatter. `--check`, `--check --json`, the
  debug log and the footer failure count all consume it.
- **Metric key**: the stable identifier of a metric in the catalogue, built as
  `<device or source>.<metric>` (`memory.standby`, `disk.3.free`, `gpu.0.temp`). A whole-source
  failure uses only the source key (`disks`). The same key appears in `--check --json` and in
  `wintop-debug.log`.
- **Label**: the human name of a metric in the `--check` report ("Free space"). It may change;
  the key may not.
