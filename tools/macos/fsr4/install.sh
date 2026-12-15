#!/bin/sh
# Sets up the optional FSR 4 upscaler for WinMac (tools/macos/fsr4/README.md):
#   sh tools/macos/fsr4/install.sh
# It downloads the community Metal port's v3.2 release, which carries the FSR 4 model data, into
# ~/Library/Application Support/fsr4-native-macos (WINMAC_FSR4_ROOT names another folder), compiles the graphs every
# WINMAC_FSR4_MODE needs with the port's own tools, checks each on the GPU and builds the bridge in target/metal-fsr4.
# Safe to run again: a folder that is there already is kept, and only what is missing is made.
# Needs macOS 26 or newer, Xcode's Metal toolchain (xcodebuild -downloadComponent MetalToolchain), Python 3, Rosetta
# and the Windows compiler setup.sh installs. Nothing here is from the game. The model data is AMD's, as that
# release distributes it: check its terms for your use.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
root="${WINMAC_FSR4_ROOT:-$HOME/Library/Application Support/fsr4-native-macos}"
url=https://github.com/UzenUPoZiTiV4ik/fsr4-native-macos/releases/download/crossover-v3.2/fsr4-mac-v3.2-crossover.zip
sha=fe224feb7a7a716ff54ff728292a48991d2c0f9edca345e0f89acd07468d44a3
cc="${WINDOWS_CC:-$(brew --prefix 2>/dev/null)/bin/x86_64-w64-mingw32-gcc}"
arm64_cc="${WINMAC_METAL_CC:-}"
if [ -z "$arm64_cc" ]; then
    for cand in \
        "${WINMAC_LLVM_MINGW:-}/bin/arm64ec-w64-mingw32-clang" \
        "$repo/target/llvm-mingw/bin/arm64ec-w64-mingw32-clang" \
        "$HOME/Library/Caches/winmac-macos-arm64/target/llvm-mingw/bin/arm64ec-w64-mingw32-clang"; do
        [ -x "$cand" ] && { arm64_cc="$cand"; break; }
    done
fi

xcrun -f metal >/dev/null 2>&1 || { echo "fsr4: Xcode's Metal toolchain is missing: xcodebuild -downloadComponent MetalToolchain" >&2; exit 1; }
if [ ! -x "$cc" ] && [ ! -x "$arm64_cc" ]; then
    echo "fsr4: no Windows compiler at $cc: run ./setup.sh or tools/macos/setup-arm64.sh first (or set WINDOWS_CC)" >&2
    exit 1
fi
if pgrep -f 'winmac[.]exe run' >/dev/null; then echo "fsr4: quit the game first" >&2; exit 1; fi

if [ ! -d "$root/src" ]; then
    case "$root" in /*) ;; *) echo "fsr4: WINMAC_FSR4_ROOT must be an absolute path" >&2; exit 1;; esac
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    echo "fsr4: downloading the port's v3.2 release (30 MB)"
    curl -fL --retry 3 -o "$tmp/fsr4.zip" "$url"
    [ "$(shasum -a 256 "$tmp/fsr4.zip" | cut -d' ' -f1)" = "$sha" ] || { echo "fsr4: the download does not match its checksum" >&2; exit 1; }
    unzip -q "$tmp/fsr4.zip" -d "$tmp/x"
    mkdir -p "$(dirname "$root")"
    mv "$tmp/x/fsr4-mac-v3.2-crossover" "$root"
fi

# The game's upscale has reversed depth, render-size motion without jitter and asks for auto exposure (ae1); the
# smoke test also runs a manual exposure (ae0).
cd "$root"
echo "fsr4: compiling graphs (about a minute the first time)"
for ae in 0 1; do
    for fix in 0 1; do
        python3 -I -B tools/fsr412/compile_fsr412.py --root "$root" --builddir "$root/build" --res 1080 \
            --depth-inverted 1 --low-res-mv 1 --jittered-mv 0 --colorspace 0 --auto-exposure "$ae" --optimize 1 \
            --ultra-performance 0 --external-post-cnb 1 --lossy 0 --pixelization-fix "$fix" >/dev/null
    done
    for profile in exact-fast exact lossy; do
        python3 -B tools/compile_fsr411.py --root "$root" --builddir "$root/build" --res 1080 \
            --depth-inverted 1 --low-res-mv 1 --jittered-mv 0 --colorspace 0 --auto-exposure "$ae" --optimize 1 \
            --ultra-performance 0 --profile "$profile" --external-post-cnb 1 --strict-math 0 --post-cnb-alias 1 \
            --temporal-quality 0 >/dev/null
    done
done
python3 -I -B tools/fsr412/native_model.py --tier 1080 --preset normal --outdir "$root/build/fsr412_native_1080" \
    --profile int8-lite --root "$root" >/dev/null
python3 -I -B tools/gen_fsr411_native.py --tier 1080 --preset normal --profile exact \
    --outdir "$root/build/fsr411_native_1080" >/dev/null
python3 -I -B tools/gen_fsr411_native.py --tier 1080 --preset normal --profile lossy \
    --outdir "$root/build/fsr411_native_1080_lossy" >/dev/null

cd "$repo"
smoke_arch=x86_64
if [ ! -x "$cc" ] && [ -x "$arm64_cc" ]; then smoke_arch=arm64; fi
for mode in lite lite-pixfix full full-exact full-lossy; do
    if WINMAC_BRIDGE_ARCH="$smoke_arch" WINMAC_FSR4_ROOT="$root" WINMAC_FSR4=1 WINMAC_FSR4_MODE="$mode" sh "$here/smoke.sh" >/dev/null 2>"$repo/target/fsr4-smoke.log"; then
        echo "fsr4: $mode runs on this GPU"
    else
        echo "fsr4: $mode failed its check (target/fsr4-smoke.log); MetalFX temporal upscales if it is chosen" >&2
    fi
done
if [ -x "$cc" ]; then
    WINMAC_FSR4_ROOT="$root" WINMAC_BUILD_FSR4=1 sh "$repo/tools/macos/metal-bridge.sh" "$repo/target/metal-fsr4" "$cc"
fi
if [ -x "$arm64_cc" ] && { [ -d "$repo/target/metal-arm64" ] || [ -x "$repo/target/wine-arm64/bin/wine" ] || [ -x "$HOME/Library/Caches/winmac-macos-arm64/target/wine-arm64/bin/wine" ]; }; then
    WINMAC_BRIDGE_ARCH=arm64 WINMAC_FSR4_ROOT="$root" WINMAC_BUILD_FSR4=1 sh "$repo/tools/macos/metal-bridge.sh" "$repo/target/metal-arm64-fsr4" "$arm64_cc"
fi
echo "fsr4: ready. WinMac.app uses it by default on M5; on M1 to M4 it is experimental: choose it on Graphics, Upscaler. On the command line put WINMAC_FSR4=1 in front of a launcher."
