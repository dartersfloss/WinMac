#!/bin/bash
# Starts the title on the native Metal backend. Use WINMAC_UPSCALER_MODE=quality
# for the original M5 Pro measurements (docs/REPRODUCE.md).
#   tools/macos/repro-native.sh <full path of the title's executable> [more winmac arguments]
# Any WINMAC_* switch you set before running this wins over the values below (play-main-mac.sh sets the rest).
set -u
[ -n "${1:-}" ] || { echo "usage: $0 <the game's executable> [winmac arguments]" >&2; exit 2; }
exe="$1"; shift
REPO="$(cd "$(dirname "$0")/../.." && pwd)"
WINE_IS_ARM64=0
if [ "${WINMAC_WINE_ARM64:-0}" = 1 ]; then
    WINE_IS_ARM64=1
elif [ -n "${WINE:-}" ] && file "$WINE" 2>/dev/null | grep -q 'arm64'; then
    WINE_IS_ARM64=1
fi
# WINMAC_FSR4=1 (or 412): FSR 4.1.2 INT8 Lite upscales in MetalFX temporal's place (tools/macos/fsr4/README.md). It
# needs the optional bridge in target/metal-fsr4 and its runtime folder, which sh tools/macos/fsr4/install.sh makes.
# WINMAC_FSR4_MODE picks the model (lite, lite-pixfix, full, full-exact, full-lossy). An explicit BRIDGE_DIR or
# WINMAC_METAL_DLL still wins.
case "${WINMAC_FSR4:-0}" in
    1|412)
        if [ -z "${BRIDGE_DIR:-}" ] && [ -z "${WINMAC_METAL_DLL:-}" ]; then
            if [ "$WINE_IS_ARM64" = 1 ]; then
                fsr_dir=metal-arm64-fsr4
                fsr_win=aarch64-windows
                fsr_unix=aarch64-unix
            else
                fsr_dir=metal-fsr4
                fsr_win=x86_64-windows
                fsr_unix=x86_64-unix
            fi
            fsr_dll="$REPO/target/$fsr_dir/$fsr_win/winmac_metal.dll"
            if [ -s "$fsr_dll" ] && { [ "$REPO/tools/macos/metal-bridge.sh" -nt "$fsr_dll" ] ||
                                      [ "$REPO/tools/macos/fsr4/build.sh" -nt "$fsr_dll" ]; }; then
                # A bridge older than the program reads the wrong fields (docs/tuning.md, "When something is wrong").
                echo "repro-native: the FSR 4 bridge is older than its source (sh tools/macos/fsr4/install.sh builds it again); MetalFX temporal upscales" >&2
            elif [ -s "$REPO/target/$fsr_dir/$fsr_unix/winmac_metal.so" ] && [ -s "$fsr_dll" ]; then
                BRIDGE_DIR="$fsr_dir"
            else
                echo "repro-native: FSR 4 is not installed (WinMac.app: System, FSR 4 upscaler; or sh tools/macos/fsr4/install.sh); MetalFX temporal upscales" >&2
            fi
        fi
        export WINMAC_FSR4_ROOT="${WINMAC_FSR4_ROOT:-$HOME/Library/Application Support/fsr4-native-macos}"
        ;;
esac
d() { eval "[ -n \"\${$1+x}\" ]" || export "$1=$2"; }
d WINMAC_GPU metal
if [ "$WINE_IS_ARM64" = 1 ]; then
    BRIDGE_DIR="${BRIDGE_DIR:-metal-arm64}"
    WIN_SUB=aarch64-windows
    UNIX_SUB=aarch64-unix
    bridge_root="$REPO/target/$BRIDGE_DIR"
    if [ "$BRIDGE_DIR" = metal-arm64 ] && { [ ! -f "$bridge_root/$WIN_SUB/winmac_metal.dll" ] ||
       [ ! -f "$bridge_root/$UNIX_SUB/winmac_metal.so" ] ||
       [ "$REPO/tools/macos/metal-bridge.sh" -nt "$bridge_root/$UNIX_SUB/winmac_metal.so" ]; }; then
        if [ -n "${WINMAC_METAL_CC:-}" ]; then
            CC_WIN="$WINMAC_METAL_CC"
        elif [ -n "${WINMAC_LLVM_MINGW:-}" ] && [ -x "$WINMAC_LLVM_MINGW/bin/arm64ec-w64-mingw32-clang" ]; then
            CC_WIN="$WINMAC_LLVM_MINGW/bin/arm64ec-w64-mingw32-clang"
        elif [ -x "$REPO/target/llvm-mingw/bin/arm64ec-w64-mingw32-clang" ]; then
            CC_WIN="$REPO/target/llvm-mingw/bin/arm64ec-w64-mingw32-clang"
        elif [ -x "$HOME/Library/Caches/winmac-macos-arm64/target/llvm-mingw/bin/arm64ec-w64-mingw32-clang" ]; then
            CC_WIN="$HOME/Library/Caches/winmac-macos-arm64/target/llvm-mingw/bin/arm64ec-w64-mingw32-clang"
        else
            CC_WIN="arm64ec-w64-mingw32-clang"
        fi
        WINMAC_BRIDGE_ARCH=arm64 sh "$REPO/tools/macos/metal-bridge.sh" "$bridge_root" "$CC_WIN" || exit 1
    fi
    d WINMAC_METAL_DLL "Z:$(echo "$REPO" | tr '/' '\\')\\target\\$BRIDGE_DIR\\$WIN_SUB\\winmac_metal.dll"
    export WINEDLLPATH="$bridge_root:${WINEDLLPATH:-}"
    d WINMAC_MSC_LIB /usr/local/lib/libmetalirconverter.dylib
    # On Wine 12's event-driven CoreAudio timer (10.67 ms period), steady.rs retry_full's
    # raw 1 ms Wine Sleep(1) stretches to 10-17 ms under load, phase-locking spatial audio
    # into a 100%-full loop that halves the mixer rate. Explicit WINMAC_AUDIO_STEADY=1 still wins.
    d WINMAC_AUDIO_STEADY 0
else
    BRIDGE_DIR="${BRIDGE_DIR:-metal}"                       # a folder under target/ made by tools/macos/metal-bridge.sh
    d WINMAC_METAL_DLL "Z:$(echo "$REPO" | tr '/' '\\')\\target\\$BRIDGE_DIR\\x86_64-windows\\winmac_metal.dll"
    export WINEDLLPATH="$REPO/target/$BRIDGE_DIR:${WINEDLLPATH:-}"
    d WINMAC_MSC_LIB "$REPO/target/wine-cx/lib/external/D3DMetal.framework/Versions/A/Resources/libmetalirconverter.dylib"
fi
d WINMAC_NATIVE_CLEAR_LOOPS 1
d WINMAC_NATIVE_SSE4A 1
d WINMAC_METAL_MEMLOG 1
# Memory: 24 GB Macs get a 10.8 GB Metal budget; play-main-mac.sh derives the budget for other sizes (45 % of the
# memory). No mip level is left out (see play-main-mac.sh). The step limit is empty (the title's own
# 1/15 s limit applies).
d WINMAC_TIME_STEP_MAX ""
if [ "${WINMAC_APPLE78:-0}" = 1 ] && [ "$WINMAC_GPU" = metal ]; then
    family=$("$REPO/target/$BRIDGE_DIR/gpu-family") || family=0
    case "$family" in
        1007|1008)
            d WINMAC_OUTPUT 1280x720
            d WINMAC_METAL_RETINA 0
            # On M2, fence indirect arguments after a possible GPU write.
            if [ "$family" = 1008 ]; then d WINMAC_METAL_DIRECT_INDIRECT_COMPUTE 2; fi
            echo "WinMac: Apple GPU family $family, M1/M2 profile enabled" >&2 ;;
        0|'') echo "WinMac: GPU family unavailable, skipping M1/M2 profile. Rebuild the Metal bridge." >&2 ;;
    esac
fi
d WINMAC_METAL_TEX_MIP_DROP 0
cd "$REPO" || exit 1
# WINMAC_CONSOLE=series-x plays the Series X profile (more memory and GPU load; not measured on 24 GB).
exec bash tools/macos/play-main-mac.sh "$exe" --console "${WINMAC_CONSOLE:-series-s}" "$@"
