#!/bin/sh
# Verifies RAM-aware WINMAC_METAL_RT_POSITIONS_MB sizing in tools/macos/rays.sh.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
fixture="$(mktemp -d "${TMPDIR:-/tmp}/winmac-rt-pos.XXXXXX")"
trap 'rm -rf "$fixture"' EXIT

dir="$fixture/tools/macos"
bin="$fixture/bin"
mkdir -p "$dir" "$bin" "$fixture/shaders/replace"
ln -s "$root/shaders/replace/rt" "$fixture/shaders/replace/rt"
for name in repro-native play-main-mac rays rays-compute; do
    cp "$root/tools/macos/$name.sh" "$dir/"
done

cat >"$dir/winmac.sh" <<'STUB'
#!/bin/sh
echo "${WINMAC_METAL_RT_POSITIONS_MB-unset}"
STUB
chmod +x "$dir/winmac.sh"

cat >"$bin/sysctl" <<'STUB'
#!/bin/sh
if [ "${1:-}" = "-n" ] && [ "${2:-}" = "hw.memsize" ]; then
    if [ "${STUB_MEMSIZE:-}" = "fail" ]; then
        exit 1
    fi
    printf '%s\n' "${STUB_MEMSIZE:-0}"
    exit 0
fi
exec /usr/sbin/sysctl "$@"
STUB
chmod +x "$bin/sysctl"

check() {
    expected=$1
    memsize=$2
    shift 2
    actual=$(env -i PATH="$bin:/usr/bin:/bin:/usr/sbin:/sbin" STUB_MEMSIZE="$memsize" RAYS=1 "$@" bash "$dir/repro-native.sh" test.exe 2>/dev/null)
    if [ "$actual" != "$expected" ]; then
        echo "Expected WINMAC_METAL_RT_POSITIONS_MB=$expected for mem=$memsize ($*), got $actual" >&2
        exit 1
    fi
}

# <= 32 GiB keeps 256 MiB
check 256 17179869184   # 16 GiB
check 256 25769803776   # 24 GiB
check 256 34359738368   # 32 GiB

# > 32 GiB scales to 512 MiB
check 512 38654705664   # 36 GiB
check 512 51539607552   # 48 GiB
check 512 68719476736   # 64 GiB
check 512 274877906944  # 256 GiB

# Explicit override always wins
check 384 25769803776 WINMAC_METAL_RT_POSITIONS_MB=384
check 384 68719476736 WINMAC_METAL_RT_POSITIONS_MB=384

# Failing sysctl safely falls back to 256 MiB
check 256 fail

echo "rt-positions-budget.sh: ok"
