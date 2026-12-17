#!/bin/sh
# Builds WinMac for Windows and runs it on macOS under CrossOver Wine with
# Apple's D3DMetal. Arguments go to winmac.exe, for example:
#   tools/macos/winmac.sh config
#   tools/macos/winmac.sh run --execute <path to the game's executable>
# WINE defaults to the Wine that tools/macos/build-crossover-wine.sh builds:
# this checkout's own (target/wine-cx), else the one behind the space-free
# link in ~/Library/Caches/winmac-macos. Every checkout's setup points that
# link at its own target/, so it names whichever ran setup last; only the
# build needs it.
# WINMAC_DIAGNOSTICS=1 builds with the diagnostics feature (debug logs,
# black-frame reports, frame capture and the other debugging switches).
set -e
# Resolve a caller-supplied relative path before entering the checkout.
case "${WINE:-}" in
    ''|/*) ;;
    *) WINE="$PWD/$WINE" ;;
esac
cd "$(dirname "$0")/../.."
ROOT="$PWD"
TARGET=x86_64-pc-windows-gnullvm
export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
if [ -z "${WINE:-}" ]; then
    if [ "${WINMAC_WINE_ARM64:-0}" = 1 ]; then
        for cand in "$ROOT/target/wine-arm64/bin/wine" "$HOME/Library/Caches/winmac-macos-arm64/target/wine-arm64/bin/wine"; do
            [ -x "$cand" ] && { WINE="$cand"; break; }
        done
    fi
    if [ -z "${WINE:-}" ]; then
        WINE="$ROOT/target/wine-cx/bin/wine"
        [ -x "$WINE" ] || WINE="$HOME/Library/Caches/winmac-macos/target/wine-cx/bin/wine"
    fi
fi
[ -x "$WINE" ] || { echo "no Wine at $WINE: run tools/macos/build-crossover-wine.sh (or tools/macos/build-wine-arm64.sh for ARM64) first" >&2; exit 1; }
WINE_IS_ARM64=0
if file -bL "$WINE" 2>/dev/null | head -n 1 | grep -q 'arm64'; then
    WINE_IS_ARM64=1
fi
SDK_DIR="${WINMAC_ARM64EC_SDK:-$HOME/Library/Caches/winmac-macos-arm64/arm64ec-sdk}"
if [ -z "${WINMAC_ARM64EC+x}" ] && [ "$WINE_IS_ARM64" = 1 ] \
    && [ -f "$SDK_DIR/crt/lib/arm64ec/msvcrt.lib" ] \
    && [ -d "$(rustc --print sysroot 2>/dev/null)/lib/rustlib/arm64ec-pc-windows-msvc" ]; then
    WINMAC_ARM64EC=1
fi
if [ "${WINMAC_ARM64EC:-0}" = 1 ]; then
    [ "$WINE_IS_ARM64" = 1 ] || {
        echo "WINMAC_ARM64EC=1 requires native ARM64 Wine (set WINMAC_WINE_ARM64=1)" >&2
        exit 1
    }
    [ -f "$SDK_DIR/crt/lib/arm64ec/msvcrt.lib" ] || {
        echo "ARM64EC SDK not found at $SDK_DIR: run tools/macos/fetch-arm64ec-sdk.sh first" >&2
        exit 1
    }
    TARGET=arm64ec-pc-windows-msvc
fi
if [ "${WINMAC_GPU:-}" != metal ]; then
    [ -d "$(dirname "$WINE")/../lib/external/D3DMetal.framework" ] || {
        echo "D3DMetal is missing: copy the redist/lib folder of Apple's evaluation environment over $(dirname "$WINE")/../lib" >&2
        exit 1
    }
fi
# The 64-thread argument clamp is compiled at build time with a native DXC on PATH
# or with the DXC that D3DMetal ships: CrossOver's own compiler refuses it, and
# without it the one-thread form runs instead. A WINMAC_HELPER_DXC already set wins.
if [ -z "${WINMAC_HELPER_DXC:-}" ]; then
    native_dxc=$(command -v dxc 2>/dev/null || true)
    if [ -n "$native_dxc" ] && [ -x "$native_dxc" ]; then
        export WINMAC_HELPER_DXC="$native_dxc"
    fi
fi
if [ -z "${WINMAC_HELPER_DXC:-}" ]; then
    if [ -z "${DXC_LIB:-}" ]; then
        for cand in \
            "$(dirname "$WINE")/../lib/external/D3DMetal.framework/Versions/A/Resources/libdxcompiler.dylib" \
            "$ROOT/target/wine-cx/lib/external/D3DMetal.framework/Versions/A/Resources/libdxcompiler.dylib" \
            "$HOME/Library/Caches/winmac-macos/target/wine-cx/lib/external/D3DMetal.framework/Versions/A/Resources/libdxcompiler.dylib"; do
            [ -f "$cand" ] && { DXC_LIB="$cand"; break; }
        done
    fi
    if [ -n "${DXC_LIB:-}" ] && [ -f "$DXC_LIB" ]; then
        # A build product of this checkout, as its target/ holds them.
        helper="$ROOT/target/dxc-d3dmetal"
        mkdir -p "$ROOT/target"
        if [ ! -x "$helper" ] || [ tools/macos/dxc-d3dmetal.sh -nt "$helper" ]; then
            sh tools/macos/dxc-d3dmetal.sh "$helper" || helper=
        fi
        if [ -n "$helper" ]; then
            export DXC_LIB WINMAC_HELPER_DXC="$helper"
        fi
    fi
fi
# CrossOver can run a Windows program as a named link to wine-preloader.
# MetalFX temporal upscaling checks that the running process has a valid code signature.
# Check all launchers on every start, including after a source build of Wine.
# Skip under native ARM64 Wine, whose wine.app carries a provisioned Apple Developer
# signature for cross-architecture-support that ad-hoc signing would strip.
if [ "$WINE_IS_ARM64" = 0 ]; then
    wine_loader="$(dirname "$WINE")/../lib/wine/x86_64-unix/wine"
    for loader in "$WINE" "$wine_loader" "$wine_loader-preloader"; do
        [ -f "$loader" ] || continue
        codesign --verify "$loader" 2> /dev/null || codesign -f -s - "$loader" > /dev/null 2>&1 ||
            echo "winmac.sh: could not sign $loader; MetalFX temporal upscaling will fall back to spatial" >&2
    done
fi
if [ "${WINMAC_DIAGNOSTICS:-0}" = 1 ]; then
    cargo build --quiet --release -p winmac --features diagnostics --target "$TARGET"
else
    cargo build --quiet --release -p winmac --target "$TARGET"
fi
# Ask Cargo where it built the executable, including any configured target directory.
metadata=$(cargo metadata --format-version 1 --no-deps)
target_dir=$(printf '%s\n' "$metadata" | /usr/bin/plutil -extract target_directory raw -o - -)
# WINMAC_SET=<name> reads the switches in tools/macos/sets/<name>.txt (one
# NAME=value a line, # comments), as a named set testers can compare runs by.
# A variable already set in the environment wins over the set.
if [ -n "${WINMAC_SET:-}" ]; then
    case "$WINMAC_SET" in
        *[!A-Za-z0-9_-]*) echo "WINMAC_SET names a file in tools/macos/sets: $WINMAC_SET" >&2; exit 1 ;;
    esac
    applied=
    set_file="$ROOT/tools/macos/sets/$WINMAC_SET.txt"
    [ -f "$set_file" ] || { echo "no switch set $WINMAC_SET: the sets are $(ls "$ROOT/tools/macos/sets" | sed 's/\.txt$//' | tr '\n' ' ')" >&2; exit 1; }
    while IFS= read -r line || [ -n "$line" ]; do
        case "$line" in
            ''|'#'*) continue ;;
        esac
        name=${line%%=*}
        case "$name" in
            WINMAC_*|WINE*) ;;
            *) echo "$set_file: not a WINMAC_ or WINE variable: $line" >&2; exit 1 ;;
        esac
        if ! printenv "$name" > /dev/null; then
            export "$name=${line#*=}"
        fi
        applied="${applied:+$applied }$name=$(printenv "$name")"
    done < "$set_file"
    echo "switch set $WINMAC_SET: $applied" >&2
fi
if [ "$WINE_IS_ARM64" = 1 ]; then
    if [ -z "${WINEPREFIX:-}" ]; then
        _translator="${WINMAC_ARM64_TRANSLATOR:-auto}"
        _has_crossarch=0
        [ -f "$(dirname "$WINE")/../lib/wine/aarch64-windows/libcrossarchitecture.dll" ] && _has_crossarch=1
        if [ "$_translator" != fex ] && { [ "$_translator" = crossarch ] || [ "$_has_crossarch" = 1 ]; }; then
            if [ -d "$ROOT/target/wineprefix-arm64-play-crossarch" ]; then
                WINEPREFIX="$ROOT/target/wineprefix-arm64-play-crossarch"
            elif [ -d "$HOME/Library/Caches/winmac-macos-arm64/target/wineprefix-arm64-play-crossarch" ]; then
                WINEPREFIX="$HOME/Library/Caches/winmac-macos-arm64/target/wineprefix-arm64-play-crossarch"
            fi
        fi
        if [ -z "${WINEPREFIX:-}" ]; then
            if [ -d "$ROOT/target/wineprefix-arm64-play" ]; then
                WINEPREFIX="$ROOT/target/wineprefix-arm64-play"
            elif [ -d "$HOME/Library/Caches/winmac-macos-arm64/target/wineprefix-arm64-play" ]; then
                WINEPREFIX="$HOME/Library/Caches/winmac-macos-arm64/target/wineprefix-arm64-play"
            elif [ "$_translator" = crossarch ]; then
                WINEPREFIX="$ROOT/target/wineprefix-arm64-play-crossarch"
            else
                WINEPREFIX="$ROOT/target/wineprefix-arm64-play"
            fi
        fi
    fi
    export WINEPREFIX
    export LMISXH_AKMOCL_EFLAGS="${LMISXH_AKMOCL_EFLAGS:-0}"
    export WINEMSYNC="${WINEMSYNC:-1}"
    export FEX_MULTIBLOCK="${FEX_MULTIBLOCK:-1}"
    export FEX_DISKCACHE="${FEX_DISKCACHE:-1}"
    export FEX_DISABLEL2CACHE="${FEX_DISABLEL2CACHE:-1}"
    export FEX_DISKCACHEMAXFILESIZE="${FEX_DISKCACHEMAXFILESIZE:-4294967296}"
else
    export WINEPREFIX="${WINEPREFIX:-$ROOT/target/wineprefix-play}"
fi
export WINEDEBUG="${WINEDEBUG:--all}"
export WINEDLLOVERRIDES="mscoree,mshtml=;winedbg.exe=d;d3d12,d3d12core,dxgi=b${WINEDLLOVERRIDES:+;$WINEDLLOVERRIDES}"
# winmac.exe runs under Wine and expects a Windows path for WINMAC_CACHE_DIR,
# while metal-bridge.sh converts Z:\... back to POSIX automatically.
case "${WINMAC_CACHE_DIR:-}" in
    /*) export WINMAC_CACHE_DIR="Z:$(printf '%s' "$WINMAC_CACHE_DIR" | tr '/' '\\')" ;;
esac
# Wine prefers raw HID for Sony pads, hiding them from XInput. Use SDL in our
# dedicated play prefix only. Respect an existing explicit choice (including 0).
if [ "$WINEPREFIX" = "$ROOT/target/wineprefix-play" ] &&
   [ -f "$(dirname "$WINE")/../lib/libSDL2-2.0.0.dylib" ] &&
   [ "${WINMAC_HOST_PADS:-1}" != 0 ] &&
   { [ "${1:-}" = --version ] || [ "${1:-}" = run ]; } &&
   ! grep -qi '^"DisableHidraw"=' "$WINEPREFIX/system.reg" 2>/dev/null; then
    bus='HKLM\System\CurrentControlSet\Services\winebus'
    if ! "$WINE" reg query "$bus" /v DisableHidraw >/dev/null 2>&1; then
        if "$WINE" reg add "$bus" /v DisableHidraw /t REG_DWORD /d 1 /f >/dev/null; then
            echo "Enabled SDL controller input in WinMac. If your pad is missing, quit Wine and relaunch." >&2
        else
            echo "Could not enable SDL controller input. See docs/macos.md." >&2
        fi
    fi
fi
# Rosetta tells the game about AVX and AVX2, which it may check for.
# Skip under native ARM64 Wine (no Rosetta).
if [ "$WINE_IS_ARM64" = 0 ]; then
    export ROSETTA_ADVERTISE_AVX=1
fi
# WINMAC_METAL=1: the native Metal bridge (docs/metal/). Builds the Mac-side
# dylib and injects it into Wine's process; winmac.exe connects to it through
# the file WINMAC_METAL_BOX names.
# A macOS path is turned into the Wine one (Z: is the Mac's /): the title profile
# (WINMAC_TITLE_PROFILE), and any argument that names an existing file or folder.
case "${WINMAC_TITLE_PROFILE:-}" in /*) WINMAC_TITLE_PROFILE="Z:$(printf '%s' "$WINMAC_TITLE_PROFILE" | tr '/' '\\')"; export WINMAC_TITLE_PROFILE ;; esac
for arg in "$@"; do
    case "$arg" in
        /*) [ -e "$arg" ] && arg="Z:$(printf '%s' "$arg" | tr '/' '\\')" ;;
    esac
    set -- "$@" "$arg"
    shift
done
# Warm with the final launch environment, including the selected switch set.
# Resolve the pack after Wine path conversion using the launcher executable path.
if [ "${1:-}" = run ] && [ "${2:-}" = --execute ] && [ "${WINMAC_GPU:-}" = metal ]; then
    mode=${WINMAC_PREWARM:-auto}
    case "$mode" in
        0) ;;
        auto|1|only|recent)
            jobs=${WINMAC_PREWARM_JOBS:-4}
            case "$jobs" in ''|*[!0-9]*|0*) echo "Expected positive WINMAC_PREWARM_JOBS" >&2; exit 2 ;; esac
            pack=$(printf '%s' "$3" | tr '\\' '/')
            pack="${pack%/*}/shaders.rpf"
            if [ "$mode" = recent ]; then
                if [ -n "${WINMAC_METAL_NO_CACHE+x}" ] || [ "${WINMAC_METAL_CACHE:-}" = 0 ]; then
                    echo "Recent pipeline preparation requires Metal caching" >&2
                    exit 2
                fi
                exec "$WINE" "$target_dir/$TARGET/release/winmac.exe" translate --cache --pipelines --jobs "$jobs" "$pack"
            fi
            if [ "$mode" = auto ] && { [ -n "${WINMAC_METAL_NO_CACHE+x}" ] || [ "${WINMAC_METAL_CACHE:-}" = 0 ]; }; then
                echo "Skipping shader preparation with caching disabled" >&2
            elif WINMAC_PREWARM="$mode" bash tools/macos/prewarm-metal.sh "$WINE" "$target_dir/$TARGET/release/winmac.exe" "$pack" "$jobs"; then
                [ "$mode" != only ] || exit 0
            else
                status=$?
                [ "$mode" = auto ] || exit "$status"
                echo "Shader preparation failed. Continuing with in-game translation." >&2
            fi
            ;;
        *) echo "Expected WINMAC_PREWARM=auto, 0, 1, only or recent" >&2; exit 2 ;;
    esac
fi
set --  "$WINE" "$target_dir/$TARGET/release/winmac.exe" "$@"
if [ "${WINMAC_METAL:-0}" = 1 ]; then
    cargo build --quiet --release -p winmac-metal-host --target x86_64-apple-darwin
    export WINMAC_METAL_BOX="$target_dir/metal-box.txt"
    rm -f "$WINMAC_METAL_BOX" "${WINMAC_METAL_BOX%.txt}.claimed"
    set -- /usr/bin/env DYLD_INSERT_LIBRARIES="$target_dir/x86_64-apple-darwin/release/libwinmac_metal_host.dylib" "$@"
fi
exec "$@"
