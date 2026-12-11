# ADR 0002: FPS from ETW; RTSS stays to pick the game and as a fallback

- **Status:** accepted
- **Date:** 2026-11-22, confirmed 2026-11-26 (recorded 2026-12-11)

## Context

wintop replaces the graphs window of MSI Afterburner, so it needs the FPS, the frametime and the
1%/0.1% lows of the game in focus. The first versions read them from RTSS (RivaTuner Statistics
Server): a frametime named pipe fed by the RTSS hook and its Shared Memory. The pipe only works
for games opened after wintop, and the Shared Memory only gives an approximate rate.

The user's rules: as little background software as possible (no Afterburner, no HWiNFO), but
RTSS stays, because it picks the game, gives the API, resolution and GPU time, and coexists with
the anticheats. On 2026-11-26 a full PresentMon-style replacement of RTSS was evaluated: it needs
`DxgKrnl` DMA events, which have no PID filter in the kernel, and the exact API would be lost
without hooking the game, which an anticheat would flag.

## Decision

- Frame timing comes from an ETW real-time session first: DXGI `Present_Start` filtered by the
  game's PID, NVIDIA Reflex markers (`PCLStatsTraceLoggingProvider`) for DLSS frame generation,
  and the `Intel-PresentMon` provider for FSR, XeSS and AFMF frame generation (since 1.4.8). It
  works for games opened before wintop and shows `ETW: exact`.
- RTSS is kept: it picks the game and gives API, resolution and GPU time; its pipe (`pipe:
  exact`) and Shared Memory (`approx.`) are the fallbacks for APIs without DXGI presents (Vulkan,
  OpenGL, D3D9) or when ETW is unavailable.
- Lows are computed by wintop over a 60 s window (RTSS only fills them in benchmark mode).
- `f` hides the game box for users who do not want it.

## Consequences

- No TDH: the ETW event layouts are parsed by hand and covered by fuzz tests.
- Two sources can disagree; the label says which one is in use.
- RTSS remains a recommended dependency, offered by the installer.

## When to revisit

Reopen when Windows offers per-process GPU present timing without a kernel session or a hook, or
when RTSS stops coexisting with a major anticheat.
