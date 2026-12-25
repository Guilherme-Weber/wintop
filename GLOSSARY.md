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

## Interface

- **Sensor walk** (`sensors_tab::walk`): the single list of physical sensors (CPU, GPU n,
  disks). The Sensors tab builds its rows from it, and the session min/max follows it.
- **Sensor id** (`SensorId`): the typed identity of a numeric sensor, the key of its session
  min/max. A disk id includes the model, so a different disk on the same number starts fresh.
- **Disk reading** (`State::disk_readings`): a slow-thread temperature/SMART reading joined to
  the fast-thread disk (same number; same model when known). `current = false` means another
  disk took the number and the reading must wait.
- **Preferences** (`config::Prefs`): what the interface changes and saves to `config.toml`
  (interval, theme, pool folding, game box, columns, alerts). `Config` and `State` hold the same
  value; `NO_COLOR` is not a preference (`State::forced_mono`). `view/controller.rs` derives `Effect`s by comparing
  `Prefs` and `View` before and after each key or click; a reload from `config::Store` applies
  them without saving back.
- **Controller / Effect** (`view/controller.rs`): pure state handlers (`on_key`, `on_mouse`,
  `on_paste`, `on_update_offer`, `ingest`, `sync_config`, `apply_config`) that mutate `State`
  and return `(dirty, Vec<Effect>)` for `ui::LoopRuntime` to execute in the OS/engine.
- **Config store** (`config::Store`): single owner of `config.toml` persistence (`cfg-save`
  worker with coalescing queue, rollback on write failure, and mtime-based reload).
- **Table** (`view/table.rs`): shared sorting, filtering, selection, and rendering contract for
  list tabs (`SortCol`, `TableInput`, `TableOps`, `render_table`).
