#!/bin/sh
# Verify WINMAC_AUDIO_STEADY defaults for CrossOver/Rosetta vs native ARM64 Wine 12
# across both play-main-mac.sh and repro-native.sh without running Wine.
set -eu
cd "$(dirname "$0")/../../.."
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/tools/macos" \
         "$root/target/metal-arm64/aarch64-windows" \
         "$root/target/metal-arm64/aarch64-unix"
cp tools/macos/play-main-mac.sh tools/macos/repro-native.sh "$root/tools/macos/"
: > "$root/target/metal-arm64/aarch64-windows/winmac_metal.dll"
: > "$root/target/metal-arm64/aarch64-unix/winmac_metal.so"
cat > "$root/tools/macos/winmac.sh" <<'STUB'
#!/bin/sh
set -u
echo "${WINMAC_AUDIO_STEADY:-_}"
STUB
chmod +x "$root/tools/macos/winmac.sh"

run_play() {
    env -i PATH="$PATH" WINMAC_GPU=metal RAYS=0 "$@" sh "$root/tools/macos/play-main-mac.sh" test.exe 2>/dev/null
}
run_repro() {
    env -i PATH="$PATH" RAYS=0 "$@" bash "$root/tools/macos/repro-native.sh" test.exe 2>/dev/null
}

# CrossOver / Rosetta defaults to 1; explicit 0 still wins.
test "$(run_play)" = 1
test "$(run_play WINMAC_AUDIO_STEADY=0)" = 0
test "$(run_repro)" = 1
test "$(run_repro WINMAC_AUDIO_STEADY=0)" = 0

# Native ARM64 Wine 12 via WINMAC_WINE_ARM64=1 defaults to 0; explicit 1 still wins.
test "$(run_play WINMAC_WINE_ARM64=1)" = 0
test "$(run_play WINMAC_WINE_ARM64=1 WINMAC_AUDIO_STEADY=1)" = 1
test "$(run_repro WINMAC_WINE_ARM64=1)" = 0
test "$(run_repro WINMAC_WINE_ARM64=1 WINMAC_AUDIO_STEADY=1)" = 1

# Native ARM64 Wine 12 detected via an arm64 WINE binary without WINMAC_WINE_ARM64=1.
if file /usr/bin/true 2>/dev/null | grep -q 'arm64'; then
    test "$(run_play WINE=/usr/bin/true)" = 0
    test "$(run_play WINE=/usr/bin/true WINMAC_AUDIO_STEADY=1)" = 1
    test "$(run_repro WINE=/usr/bin/true)" = 0
    test "$(run_repro WINE=/usr/bin/true WINMAC_AUDIO_STEADY=1)" = 1
fi
