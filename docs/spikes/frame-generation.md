# Historical spike: DLSS Frame Generation via ETW

> [!NOTE]
> **Historical record (2026-11-22).** This spike investigated measuring both presented and real rendered FPS under DLSS Frame Generation without MSI Afterburner. The findings were implemented in `src/collect/etw.rs` starting in `wintop` v1.2.0.

Tool: `examples/spike_framegen.rs` (`cargo run --release --example spike_framegen [seconds] [pid]` from an elevated terminal). Hardware: RTX 5070 Ti, RTSS Shared Memory v2.21.

## Test runs

| Target | Frame Gen | Observed event rates |
| --- | --- | --- |
| `fps_probe` (D3D11, 100 FPS, no Reflex) | Off | DXGI, DxgKrnl, NVIDIA driver events, and RTSS all reported 96/s |
| Zenless Zone Zero (D3D12, Reflex, DLSS FG) | Off (menus) | ~160 FPS across DXGI, Reflex markers, and RTSS |
| Zenless Zone Zero | On (gameplay, MFG 4x) | DXGI ~190/s; Reflex `SIM_START` ~47/s; exact 4× ratio |

## Event sources evaluated

- **`PCLStatsTraceLoggingProvider`** (TraceLogging provider registered by games with NVIDIA Reflex):
  - `PCLStatsEvent` (`Marker`, `FrameID`): emits `SIM_START` (`0`) through `PRESENT_END` (`5`) once per **real** rendered frame. With Frame Generation enabled, also emits `OUT_OF_BAND_PRESENT_START/END` (`11`/`12`) once per **presented** frame.
  - `PCLStatsEventV3` (`Marker`, `FrameID`, `Value`): emitted with Frame Generation active; `Marker = 22` fires once per real frame with `Value` equal to the Frame Generation multiplier (`4` under MFG 4x).
- **`NV-wgf2um-tracelogger`** (NVIDIA driver TraceLogging): exposes `PresentCBInfo` and `AsyncRenderLatencyInfo` (`AIFrameTimeUs` ~1.7 ms), but `ReflexSimStartInfo` fires twice per frame without FG and once with FG, making it unsuitable for counting.
- **DXGI `Present_Start`** (event ID 42, PID-filtered): fires for every presented frame, including generated frames.
- **DxgKrnl `Present/Info`**: kernel provider without PID filtering; too verbose for low-CPU monitoring.
- **RTSS Shared Memory v2.21**: reports presented FPS (~190 with FG); `qwSimStartTime` advances on real frames only, but requires 1 ms polling and misses frames above ~500 real FPS.

## Measured spike CPU cost (90 s with game active)

- Unoptimized spike ETW consumer (full TDH decoding across DxgKrnl and unnamed providers): **0.101%** system CPU. The production consumer in `src/collect/etw.rs` subscribes only to PID-filtered DXGI and PCL providers without TDH decoding, bringing live `wintop` overhead under 120 FPS + markers to **0.081%**.
- RTSS 1 ms polling loop: **0.041%** system CPU (discarded due to polling ceiling).

## Outcome

Production pipeline adopted in v1.2.0:
- **Presented FPS:** DXGI `Present_Start` filtered by game PID.
- **Real FPS:** `PCLStatsEvent` `SIM_START` (`0`).
- **Multiplier:** `PCLStatsEventV3` marker `22` (`Value`), with effective ratio `presented / real` for dynamic Frame Generation.
- **Fallback:** RTSS pipe and Shared Memory remain active for non-DXGI games (Vulkan, OpenGL, D3D9).

## Follow-up spike: AMD FSR Frame Interpolation and Intel XeSS-FG (2026-12-01)

Tested on **S.T.A.L.K.E.R. 2** (`Stalker2-Win64-Shipping.exe`, D3D12, RTX 5070 Ti, 60 s per mode) after extending `examples/spike_framegen.rs` to subscribe to the cross-vendor **`Intel-PresentMon`** ETW provider (`{ECAA4712-4644-442F-B94C-A32F6CF8A499}`) with packed binary parsing (no TDH required):

| Mode (60 s live run) | DXGI `Present/Start` | `Intel-PresentMon` events | `PCLStats` `SIM_START` | Observed ratio |
| --- | --- | --- | --- | --- |
| AMD FSR Frame Interpolation | 7,108 (~160/s) | `AppSimStart`: 3,557 (~80/s), `AppPresentStart`: 3,556 (~80/s) | 3,556 (~80/s) | 2.00× exact |
| Intel XeSS-FG | 5,833 (~100/s) | `PresentFrameType(Orig)`: 2,916, `PresentFrameType(XeFG)`: 2,917, `AppSimStart`: 2,917 | 0 (inactive) | 2.00× exact (100% of frames classified) |

Because `S.T.A.L.K.E.R. 2` emits both `PCL` `SIM_START` and `Intel-PresentMon` `AppSimStart` under FSR Frame Interpolation, `EtwFrames` keeps separate queues per source and selects by priority (`PresentFrameType`/`FlipFrameType` explicit classification first, then `PCL`, then `Intel-PresentMon` `AppSimStart`) so real frames are never double-counted. Live verification also confirmed DLSS, FSR, and XeSS Frame Generation in `S.T.A.L.K.E.R. 2` (D3D12) and Frame Generation in *Indiana Jones and the Great Circle* (Vulkan). Legacy FSR 3.0/3.1 titles that emit neither `Intel-PresentMon` nor Reflex `PCL` still report presented FPS only.
