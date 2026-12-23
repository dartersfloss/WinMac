# Run Configuration Architecture & Switch Graduation Plan

This document describes the unified configuration model prototyped in
`crates/winmac-core/src/run_config.rs`, `winmac config --effective`, and
`tools/macos/profiles/`.

## Problem Statement

On `main` (`54821e14`), runtime defaults and overrides are split across six layers
using first-writer-wins shell helpers (`d()`):

1. `WinMac.app` (`tools/macos/launcher/Launch.swift`)
2. Wrapper scripts (`play-seriesx-rt.sh`, `play-24gb.sh`, `play-rays.sh`)
3. `tools/macos/repro-native.sh` (`WINMAC_SET` loader #1, GPU-family guards)
4. `tools/macos/play-main-mac.sh` (135 `d WINMAC_*` defaults, `rays.sh`, RAM/OS/GPU branches, `*_EXPLICIT` sentinels)
5. `tools/macos/winmac.sh` (`WINMAC_SET` loader #2)
6. Runtime binaries (`winmac.exe` + Metal bridge dylib + `winmac.toml` + F10 `settings.ini` + title profile)

This causes three recurring problems for players and benchmarkers:

- **Preset drift & safety hazards:** `tools/macos/sets/m4max-seriesx.txt` hardcodes
  `WINMAC_METAL_MTL4_COMPILER=1` (which crashes macOS 26 at startup, `#484`, guarded
  only in `play-main-mac.sh`) and `WINMAC_METAL_DIRECT_INDIRECT_COMPUTE=1` (reverted
  to `0` in `play-main-mac.sh` for distant scenery blinking).
- **Silent shadowing:** Because `d()` keeps the first assignment, duplicate defaults
  in shell scripts silently shadow later changes, and `WINMAC_SET` selected under
  Memory in `WinMac.app` overrides Console, Output, Upscaler, and Frame Generation
  without updating those controls.
- **Ambiguous benchmark & bug reports:** Logs do not record which settings came from
  compiled defaults, hardware detection, presets, `settings.ini`, or explicit env
  overrides, nor whether a fallback triggered or a flag was misspelled.

## Four-Category Taxonomy

Every setting belongs to exactly one category:

| Category | Role | Owned By | Examples |
|---|---|---|---|
| **1. User Intent** | Orthogonal workload definition (~14 fields) | Declarative TOML profiles (`tools/macos/profiles/*.toml`), `WinMac.app`, CLI/env | `console`, `output`, `virtual_4k_ui`, `upscaler`, `upscaler_mode`, `frame_generation`, `hdr`, `lighting`, `crowd_density`, `traffic_density`, `draw_scale`, `frame_rate` |
| **2. Hardware Policy** | Auto-detected from `HostCaps` (`gpu_family`, `ram_gb`, `macos_major`, `wine_runtime`) | Single deterministic policy table in `run_config.rs` | macOS 26 `MTL4_COMPILER=0` (`#484`); Apple 7/8 `BOUNDS=1`/`IR_YIELD=1`/`NATIVE_ATOMICS=0`; Apple 10 `FG_SPACING=1`/`PRESENT_FILTER=metalfx`; 16 GB `METAL_GOVERNOR=1`/`BUF_HEAP_MB=64`/`KEPT_MIPS_MB=320`; ARM64 Wine `SLEEP_DIRECT=audio`/`AUDIO_CUSHION_MS=20` |
| **3. Engine Baseline** | Proven universal correctness fixes and stable performance defaults | Compiled into Rust/bridge as default `on` (correctness fixes hard-baked; perf switches retain `=0` kill-switch for bisecting) | `METAL_MESH_N00`, `METAL_INT_CLEARS`, `METAL_DEPTH_PLANE_COPY`, `METAL_WRAP_RETRY`, `METAL_COMPILE_RETRY`, `HANDLE_FIX`, `METAL_NO_APP_NAP`, `METAL_SHADOW_SLABS`, `METAL_BUFFER_CACHE`, `METAL_WRAP_FAST`, `WATCH_STRIPES`, `METAL4_CMD`, `MTL4_FX`, `PAGER_ARENA`, `MIPS_ON_CARD`, `METAL_VIEW_CACHE` |
| **4. Diagnostic / Experimental** | Opt-in telemetry, captures, and A/B experiments | Explicit env or `[experimental_overrides]` only (never silently bundled in profiles) | `WINMAC_METAL_STATS`, `WINMAC_METAL_CPU_TIMES`, `WINMAC_MTL4_FG_ASYNC_Q`, `WINMAC_METAL_RT_TOP_REFIT`, `WINMAC_METAL_SHARED_PSO` |

## Single Linear Precedence Contract

```text
CompiledDefault
  -> HardwarePolicy (from HostCaps)
    -> Profile (tools/macos/profiles/<name>.toml)
      -> SettingsIni (F10 menu)
        -> ExplicitEnv / CLI args
          -> Coded Safety Fallbacks (always logged, never silent)
```

Because `ExplicitEnv` is tracked separately from `CompiledDefault` and `Profile`,
`SettingsIni` naturally overrides defaults/profiles while yielding to explicit env
overrides—eliminating `WINMAC_METALFX_FG_EXPLICIT`-style sentinel variables.

## Shader Cache Decoupling Note

`crates/winmac-gpu/src/shader_cache.rs` hashes its own source (`include_bytes!("shader_cache.rs")`)
into the cache key. When graduating shader-affecting defaults from `play-main-mac.sh`
into Rust (Phase 3), defaults should live in the resolver/config module and feed
into the cache key via the resolved shader-option bitmask rather than modifying
`shader_cache.rs` whenever a non-shader default moves.

## Using the Prototype

```sh
# Inspect effective config for the current host
winmac config --effective --profile seriesx-1440p-rt

# Simulate another Mac (e.g. M1 16 GB macOS 15, or M4 Max 36 GB macOS 26)
winmac config --effective --profile seriesx-1440p-rt --host gpu=apple9,ram=36,macos=26 --explain

# Audit legacy switch sets for conflicts
winmac config --effective --legacy-set m4max-seriesx --host gpu=apple9,ram=36,macos=26

# Export shell environment or reproducible TOML / JSON
winmac config --effective --profile bench-seriesx-1440p-nofg --format toml
tools/macos/resolve-run.sh --dry-run --profile seriesx-1440p-rt --strict

# Test a new opt-in PR switch under --strict without editing run_config.rs
WINMAC_MY_EXPERIMENT=1 winmac config --effective --profile bench-seriesx-1440p-nofg --allow-var WINMAC_MY_EXPERIMENT --strict
```

## Zero-Touch Rule for Opt-In PR Switches

Contributors adding a new opt-in `WINMAC_*` switch in a feature PR do **not**
need to register it in `run_config.rs` (avoiding merge-conflict hotspots across
open PRs). Pass `--allow-var <KEY>` (repeatable) or `WINMAC_ALLOW_UNKNOWN=<K1>,<K2>`
during `--strict` A/B runs (`#488` `ab-pr.sh`) so the PR switch under test is
accepted and hashed into `effective=` while typos on any other flag are still
caught. Registration in `run_config.rs` is only needed when a switch graduates
to a default, hardware-policy rule, or user-intent profile field.
