# Native ARM64 Wine + ARM64EC on Apple Silicon

WinMac defaults to CrossOver Wine under Rosetta 2 (`x86_64-pc-windows-gnullvm`).
Setting `WINMAC_WINE_ARM64=1` opts into running on **native ARM64 macOS Wine 12**
with **`arm64ec-pc-windows-msvc`**: WinMac's own Rust runtime, GPU command
translation, descriptor sync, DirectStorage workers, and Metal bridge execute as
native ARM64 code (no Rosetta 2), while the x86-64 title executes inside the same
ARM64EC process via either **Apple CrossArchitecture.framework** (GPTK 4.0 beta 4,
recommended) or **FEX-darwin**.

---

## Prerequisites

1. **Apple Silicon Mac** running macOS 26+ (Tahoe or newer) with Xcode Command
   Line Tools and Homebrew (`cmake`, `ninja`, `bison`, `flex`, `msitools`,
   `llvm`, `lld`, `mingw-w64`).
2. **Rust `arm64ec-pc-windows-msvc` target:**
   ```sh
   rustup target add arm64ec-pc-windows-msvc
   ```
3. **Standalone Apple Metal Shader Converter** (universal `arm64` + `x86_64` at
   `/usr/local/lib/libmetalirconverter.dylib`). D3DMetal's bundled
   `libmetalirconverter.dylib` is `x86_64`-only and cannot be `dlopen`'d by a
   native `arm64` Wine process.
4. **LLVM-MinGW (`arm64ec-w64-mingw32-clang`)** installed into
   `target/llvm-mingw` or `~/Library/Caches/winmac-macos-arm64/target/llvm-mingw`
   (or set `WINMAC_LLVM_MINGW=/path/to/llvm-mingw`).
5. **Apple Developer Signing Identity + Provisioning Profile** with the
   `com.apple.developer.cross-architecture-support` entitlement registered for
   your Mac's **Provisioning UDID** (`system_profiler SPHardwareDataType`).

---

## 1. Fetch the Microsoft ARM64EC CRT + Windows 11 SDK import libraries

```sh
tools/macos/fetch-arm64ec-sdk.sh
```

This downloads the official ARM64X hybrid `.lib` archives into
`~/Library/Caches/winmac-macos-arm64/arm64ec-sdk` (override with
`WINMAC_ARM64EC_SDK`).

---

## 2. Build Native ARM64 Wine 12 (+ optional FEX-darwin)

```sh
WINE_SIGNING_IDENTITY="Apple Development: ..." \
WINE_BUNDLE_ID="com.example.wine" \
WINE_PROVISIONING_PROFILE="/path/to/profile.provisionprofile" \
tools/macos/build-wine-arm64.sh
```

This applies the 8 Wine 12 patches in `tools/macos/patches-wine12/`, builds and
signs `target/wine-arm64` (symlinked under
`~/Library/Caches/winmac-macos-arm64/target/wine-arm64`), and builds + stages
FEX-darwin (`libarm64ecfex.dll`, `libarm64ecfex.so`) unless `SKIP_FEX_BUILD=1`.

---

## 3. Translator Setup: CrossArchitecture.framework (Recommended) vs FEX

### Apple CrossArchitecture.framework (GPTK 4.0 beta 4)

1. Stage Apple's `libcrossarchitecture.dll` and `libcrossarchitecture.so` from
   Game Porting Toolkit 4.0 beta 4 into:
   - `target/wine-arm64/lib/wine/aarch64-windows/libcrossarchitecture.dll`
   - `target/wine-arm64/lib/wine/aarch64-unix/libcrossarchitecture.so`
2. Point the CrossArch prefix's `ARM64EC` emulator registry key at it:
   ```sh
   WINEPREFIX="$PWD/target/wineprefix-arm64-play-crossarch" \
   target/wine-arm64/bin/wine reg add \
     'HKLM\Software\Microsoft\Wow64\amd64' /v '' /t REG_SZ \
     /d libcrossarchitecture.dll /f
   ```
   (Set `WINMAC_ARM64_TRANSLATOR=crossarch` or leave it at `auto`, which prefers
   `wineprefix-arm64-play-crossarch` whenever `libcrossarchitecture.dll` is
   present next to `wine`.)

### FEX-darwin

Set `WINMAC_ARM64_TRANSLATOR=fex` to select `wineprefix-arm64-play` (using the
staged `libarm64ecfex.dll` / `libarm64ecfex.so` built by
`tools/macos/build-fex-arm64.sh`).

---

## 4. Build the ARM64 Metal Bridge and Launch

`tools/macos/repro-native.sh` automatically builds `target/metal-arm64` when
`WINMAC_WINE_ARM64=1` is set (or build it manually once):

```sh
WINMAC_BRIDGE_ARCH=arm64 sh tools/macos/metal-bridge.sh \
  target/metal-arm64 \
  "$HOME/Library/Caches/winmac-macos-arm64/target/llvm-mingw/bin/arm64ec-w64-mingw32-clang"
```

Launch with native ARM64 Wine + ARM64EC + native MetalFX temporal upscaling:

```sh
WINMAC_WINE_ARM64=1 \
WINMAC_FSR4=0 \
tools/macos/repro-native.sh "/path/to/game.exe"
```

Run the Windows test suite under native ARM64 Wine:

```sh
WINMAC_WINE_ARM64=1 tools/macos/test-wine.sh -p winmac-gpu --lib
```

---

## Wine 12 & FEX Patch Queues

- **Wine 12 patches (`tools/macos/patches-wine12/`):**
  - `ntdll-skip-host-mappings.patch`: skip host-mapped regions (e.g. Metal allocations) when scanning for free Wine VA space.
  - `coreaudio-event-timer.patch`: CoreAudio event-driven timer fix.
  - `winemac-metal-functions.patch`: exports the 10-entry `macdrv_functions` table (`dlls/winemac.drv/metal_bridge.c`) so `winmac_metal.so` can attach `CAMetalLayer` to a Wine `HWND` without CrossOver.
  - `wine-msync.patch`: CrossOver's LGPL 2.1+ Mach-semaphore `inproc_sync` backend for `WINEMSYNC=1`.
  - `wine-ntdll-macos-arm64-tso-cpuregs.patch`: enables per-thread Apple Silicon Hardware TSO via `thread_set_x86_64_compat(1)` and populates dynamic ARM64 CPU ID registers + synthesized `CTR_EL0` so FEX detects LSE/LSE2/AFP/RPRES.
  - `wine-ntdll-macos-map-jit.patch`: backs `MEM_EXTENDED_PARAMETER_WINE_UNIX_JIT = 0x80000000` with `MAP_JIT`, eliminating software W^X `SIGBUS`/`SIGSEGV` + `mprotect` TLB shootdowns on FEX JIT buffers.
  - `wine-ntdll-arm64ec-reset-insimulation.patch`: clears stale `InSimulation` after `ResetToConsistentState` for `libcrossarchitecture.dll` exceptions without affecting FEX.
  - `wine-ntdll-arm64ec-crossarch-protect-lock.patch`: avoids holding `libcrossarchitecture.dll`'s global `NotifyMemoryProtect` spinlock across `PAGE_READONLY`/`PAGE_READWRITE` `NtProtectVirtualMemory` syscalls.
- **FEX patches (`tools/macos/patches-fex/`):**
  - `0001-macos-arm64-perf-codebuffer-readfile-diskcache.patch`: raises `SharedCodeBuffer` to 512 MiB initial / 1024 MiB max, short-circuits `BTCpu64NotifyReadFile` on non-executable ranges, and guards concurrent `DiskCache::Lookup` races.
  - `0002-fexcore-flush-avx-high-before-side-effects.patch`: flushes dirty `AVXHigh`/`DF`/`MM` register-cache lanes to `CPUState` before faulting instructions so `PAGE_READONLY` VEH fault-resume preserves upper 128-bit `YMM` lanes, and bumps `DiskCache::FormatVersion` (`44 -> 4401`).

---

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `wine.app` killed immediately by AMFI / `CPProfileManager Code=-212` | Profile uses Hardware UUID instead of Apple Silicon Provisioning UDID, or `wine.app` was ad-hoc re-signed | Register the **Provisioning UDID**, regenerate profile, re-run `build-wine-arm64.sh` |
| `dlopen(...libmetalirconverter.dylib): incompatible architecture (have 'x86_64', need 'arm64')` | `WINMAC_MSC_LIB` points at D3DMetal's x86_64-only copy | Install Apple's standalone Metal Shader Converter and set `WINMAC_MSC_LIB=/usr/local/lib/libmetalirconverter.dylib` |
| `winmac_metal.dll loaded without its unix library` | Missing `arm64` bridge build or `x86_64` stub on `WINMAC_METAL_DLL` | Rebuild with `WINMAC_BRIDGE_ARCH=arm64 sh tools/macos/metal-bridge.sh target/metal-arm64 <arm64ec-clang>` |
| FEX aborts or hangs at startup on upstream Wine | `LMISXH_AKMOCL_EFLAGS` unset | Export `LMISXH_AKMOCL_EFLAGS=0` (`winmac.sh` and `test-wine.sh` set this automatically) |
| `ARM64EC SDK not found` when linking `arm64ec-pc-windows-msvc` | Cached Microsoft ARM64X `.lib` files missing | Run `tools/macos/fetch-arm64ec-sdk.sh` (requires `brew install msitools`) |
