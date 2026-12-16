#!/bin/zsh
# Verifies Rosetta -> ARM64 shader cache seeding in setup-arm64.sh and
# POSIX WINMAC_CACHE_DIR -> Z:\... normalization in winmac.sh.
set -eu

REPO="${0:A:h:h:h:h}"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

fail() { print -u2 "FAIL: $*"; exit 1; }

# 1. Verify winmac.sh contains the POSIX WINMAC_CACHE_DIR normalization and check its behavior.
grep -q 'WINMAC_CACHE_DIR="Z:\$(printf' "$REPO/tools/macos/winmac.sh" \
  || fail "winmac.sh missing POSIX WINMAC_CACHE_DIR normalization"

norm() {
  local WINMAC_CACHE_DIR="$1"
  case "${WINMAC_CACHE_DIR:-}" in
      /*) WINMAC_CACHE_DIR="Z:$(printf '%s' "$WINMAC_CACHE_DIR" | tr '/' '\\')" ;;
  esac
  printf '%s' "$WINMAC_CACHE_DIR"
}
[[ "$(norm '/tmp/winmac/shared cache')" == 'Z:\tmp\winmac\shared cache' ]] || fail "POSIX path not converted"
[[ "$(norm 'Z:\already\win')" == 'Z:\already\win' ]] || fail "Z: path mutated"
[[ "$(norm 'C:\local\cache')" == 'C:\local\cache' ]] || fail "C: path mutated"
[[ "$(norm '')" == '' ]] || fail "empty path mutated"

# 2. Source setup-arm64.sh helper without running full setup.
WINMAC_SETUP_ARM64_SOURCE_ONLY=1 source "$REPO/tools/macos/setup-arm64.sh"

rosetta="$TMP/wineprefix-play"
arm64="$TMP/wineprefix-arm64-play-crossarch"
rosetta_cache="$rosetta/drive_c/users/${USER}/AppData/Local/winmac/cache"
arm64_cache="$arm64/drive_c/users/${USER}/AppData/Local/winmac/cache"

mkdir -p "$rosetta_cache/shaders" "$rosetta_cache/metal/metal-cache-v2-f1009-c0"
mkdir -p "$arm64/drive_c/users/${USER}"
print -r -- "dxil-a" > "$rosetta_cache/shaders/a.bin"
print -r -- "archive-a" > "$rosetta_cache/metal/metal-cache-v2-f1009-c0/pipelines-0.metallib"
printf 'pipe-1\npipe-2\n' > "$rosetta_cache/early-pipelines.txt"

# 3. Opt-out via WINMAC_ARM64_SEED_CACHE=0 skips seeding.
seeded_rosetta_cache=0
WINMAC_ARM64_SEED_CACHE=0 seed_cache_from_rosetta "$arm64" "$rosetta"
[[ ! -e "$arm64_cache" ]] || fail "WINMAC_ARM64_SEED_CACHE=0 should not seed"
(( seeded_rosetta_cache == 0 )) || fail "seeded_rosetta_cache should remain 0 when disabled"

# 4. Cold ARM64 prefix gets APFS-cloned shaders/, metal/, and early-pipelines.txt.
seeded_rosetta_cache=0
seed_cache_from_rosetta "$arm64" "$rosetta" > /dev/null
(( seeded_rosetta_cache == 1 )) || fail "expected seeded_rosetta_cache=1 on cold seed"
[[ "$(cat "$arm64_cache/shaders/a.bin")" == "dxil-a" ]] || fail "shaders/a.bin not seeded"
[[ "$(cat "$arm64_cache/metal/metal-cache-v2-f1009-c0/pipelines-0.metallib")" == "archive-a" ]] || fail "metal archive not seeded"
[[ "$(cat "$arm64_cache/early-pipelines.txt")" == $'pipe-1\npipe-2' ]] || fail "early-pipelines.txt not seeded"

# 5. Re-run on populated ARM64 prefix preserves existing shaders/ and merges only new early-pipelines.txt lines.
print -r -- "arm64-updated" > "$arm64_cache/shaders/a.bin"
printf 'pipe-1\npipe-2\npipe-3\n' > "$rosetta_cache/early-pipelines.txt"
printf 'pipe-1\npipe-arm64\npipe-2\n' > "$arm64_cache/early-pipelines.txt"
seeded_rosetta_cache=0
seed_cache_from_rosetta "$arm64" "$rosetta" > /dev/null
(( seeded_rosetta_cache == 1 )) || fail "expected seeded_rosetta_cache=1 when merging new early-pipelines"
[[ "$(cat "$arm64_cache/shaders/a.bin")" == "arm64-updated" ]] || fail "re-run overwrote existing ARM64 shader cache"
[[ "$(cat "$arm64_cache/early-pipelines.txt")" == $'pipe-1\npipe-arm64\npipe-2\npipe-3' ]] || fail "unexpected merged early-pipelines.txt: $(cat "$arm64_cache/early-pipelines.txt")"

# 6. Second re-run with no new lines is a no-op.
seeded_rosetta_cache=0
seed_cache_from_rosetta "$arm64" "$rosetta" > /dev/null
(( seeded_rosetta_cache == 0 )) || fail "expected no-op when early-pipelines.txt already up to date"

print "arm64-cache-seed.sh: ok"
