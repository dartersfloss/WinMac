#!/bin/sh
# End-to-end checks for `winmac config --effective`, declarative profiles,
# hardware policy auto-detection, legacy set conflict detection, and resolve-run.sh.
set -eu

REPO="$(cd "$(dirname "$0")/../../.." && pwd)"
cd "$REPO"

bin="${WINMAC_BIN:-}"
if [ -z "$bin" ]; then
    CARGO_INCREMENTAL=0 cargo build --quiet -p winmac
    bin="$REPO/target/debug/winmac"
fi

run_cfg() {
    env -i PATH="$PATH" "$@" "$bin" config --effective
}

# 1. Apple 7 (M1) 16 GB macOS 15: auto 16 GB memory policy, bounds/yield kept, FG disabled by fallback.
out1=$(env -i PATH="$PATH" "$bin" config --effective --host gpu=apple7,ram=16,macos=15,runtime=rosetta,fsr4=0 --format env)
printf '%s\n' "$out1" | grep -qx "export WINMAC_METAL_GOVERNOR='1'"
printf '%s\n' "$out1" | grep -qx "export WINMAC_METAL_BUF_HEAP_MB='64'"
printf '%s\n' "$out1" | grep -qx "export WINMAC_KEPT_MIPS_MB='320'"
printf '%s\n' "$out1" | grep -qx "export WINMAC_METAL_BOUNDS='1'"
printf '%s\n' "$out1" | grep -qx "export WINMAC_METAL_IR_YIELD='1'"
printf '%s\n' "$out1" | grep -qx "export WINMAC_NATIVE_ATOMICS='0'"
printf '%s\n' "$out1" | grep -qx "export WINMAC_METALFX_FG='0'"

# 2. Apple 9 (M4 Max) 36 GB macOS 26 with legacy m4max-seriesx flags #484 macOS 26 crash and indirect drift.
out2=$(env -i PATH="$PATH" "$bin" config --effective --host gpu=apple9,ram=36,macos=26 --legacy-set m4max-seriesx)
printf '%s\n' "$out2" | grep -q '\[conflict\].*WINMAC_METAL_MTL4_COMPILER=1 crashes at startup on macOS 26'
printf '%s\n' "$out2" | grep -q 'WINMAC_METAL_DIRECT_INDIRECT_COMPUTE=1 causes distant scenery blinking'
if env -i PATH="$PATH" "$bin" config --effective --host gpu=apple9,ram=36,macos=26 --legacy-set m4max-seriesx --strict >/dev/null 2>&1; then
    echo "Expected --strict to fail on legacy m4max-seriesx under macOS 26" >&2
    exit 1
fi

# 3. Clean declarative seriesx-1440p-rt on Apple 9 36 GB macOS 26: zero conflicts, MTL4_COMPILER=0 automatically.
out3=$(env -i PATH="$PATH" "$bin" config --effective --host gpu=apple9,ram=36,macos=26,runtime=rosetta --profile seriesx-1440p-rt --strict)
printf '%s\n' "$out3" | grep -q 'WINMAC_METAL_MTL4_COMPILER.*= 0.*\[hw:macos26-mtl4-compiler-guard\]'
printf '%s\n' "$out3" | grep -q 'WINMAC_CONSOLE.*= series-x.*\[profile:seriesx-1440p-rt\]'
printf '%s\n' "$out3" | grep -q 'WINMAC_OUTPUT.*= 2560x1440.*\[profile:seriesx-1440p-rt\]'
printf '%s\n' "$out3" | grep -q 'RAYS.*= 1.*\[profile:seriesx-1440p-rt\]'
intent3=$(printf '%s\n' "$out3" | sed -n '1s/.*intent=\([0-9a-f]*\).*/\1/p')
eff3=$(printf '%s\n' "$out3" | sed -n '1s/.*effective=\([0-9a-f]*\).*/\1/p')

# 4. Same profile on Apple 9 64 GB macOS 27 Rosetta: same intent_hash, different effective_hash (MTL4_COMPILER=1).
out4=$(env -i PATH="$PATH" "$bin" config --effective --host gpu=apple9,ram=64,macos=27,runtime=rosetta --profile seriesx-1440p-rt --strict)
intent4=$(printf '%s\n' "$out4" | sed -n '1s/.*intent=\([0-9a-f]*\).*/\1/p')
eff4=$(printf '%s\n' "$out4" | sed -n '1s/.*effective=\([0-9a-f]*\).*/\1/p')
test "$intent3" = "$intent4"
test "$eff3" != "$eff4"

# 5. Apple 9 64 GB macOS 27 ARM64 CrossArch: audio/sleep ARM64 policy active.
out5=$(env -i PATH="$PATH" "$bin" config --effective --host gpu=apple9,ram=64,macos=27,runtime=arm64-crossarch --profile seriesx-1440p-rt --strict --format env)
printf '%s\n' "$out5" | grep -qx "export WINMAC_SLEEP_DIRECT='audio'"
printf '%s\n' "$out5" | grep -qx "export WINMAC_AUDIO_CUSHION_MS='20'"
printf '%s\n' "$out5" | grep -qx "export WINMAC_METAL_MTL4_COMPILER='1'"
printf '%s\n' "$out5" | grep -qx "export WINMAC_METAL_BUF_HEAP_MB='32'"

# 6. Apple 10 (M5 Pro) 24 GB macOS 27: FG spacing=1, present filter=metalfx, budget=10.8.
out6=$(env -i PATH="$PATH" "$bin" config --effective --host gpu=apple10,ram=24,macos=27 --profile series-s-1080p-rt --strict --format env)
printf '%s\n' "$out6" | grep -qx "export WINMAC_METALFX_FG_SPACING='1'"
printf '%s\n' "$out6" | grep -qx "export WINMAC_METAL_PRESENT_FILTER='metalfx'"
printf '%s\n' "$out6" | grep -qx "export WINMAC_METAL_BUDGET_GB='10.8'"

# 7. Typo detection + --strict exit non-zero.
out7=$(env -i PATH="$PATH" WINMAC_METAL_BOUND=0 "$bin" config --effective --host gpu=apple9,ram=64,macos=27)
printf '%s\n' "$out7" | grep -q "did you mean 'WINMAC_METAL_BOUNDS'"
if env -i PATH="$PATH" WINMAC_METAL_BOUND=0 "$bin" config --effective --host gpu=apple9,ram=64,macos=27 --strict >/dev/null 2>&1; then
    echo "Expected --strict to fail on typo env var WINMAC_METAL_BOUND" >&2
    exit 1
fi

# 7b. --allow-var and WINMAC_ALLOW_UNKNOWN allow zero-touch opt-in PR switches under --strict while still catching typos.
if env -i PATH="$PATH" WINMAC_MY_PR_EXP=1 "$bin" config --effective --host gpu=apple9,ram=64,macos=27 --strict >/dev/null 2>&1; then
    echo "Expected --strict to fail on unregistered WINMAC_MY_PR_EXP without --allow-var" >&2
    exit 1
fi
allow_out=$(env -i PATH="$PATH" WINMAC_MY_PR_EXP=1 "$bin" config --effective --host gpu=apple9,ram=64,macos=27 --allow-var WINMAC_MY_PR_EXP --strict)
printf '%s\n' "$allow_out" | grep -q 'overrides=1 fallbacks=0 warnings=0'
if env -i PATH="$PATH" WINMAC_MY_PR_EXP=1 WINMAC_METAL_BOUND=0 "$bin" config --effective --host gpu=apple9,ram=64,macos=27 --allow-var WINMAC_MY_PR_EXP --strict >/dev/null 2>&1; then
    echo "Expected --strict with --allow-var to still fail on typo WINMAC_METAL_BOUND" >&2
    exit 1
fi
env -i PATH="$PATH" WINMAC_ALLOW_UNKNOWN=WINMAC_MY_PR_EXP WINMAC_MY_PR_EXP=1 "$bin" config --effective --host gpu=apple9,ram=64,macos=27 --strict >/dev/null
env -i PATH="$PATH" WINMAC_BIN="$bin" WINMAC_MY_PR_EXP=1 sh "$REPO/tools/macos/resolve-run.sh" --dry-run --host gpu=apple9,ram=64,macos=27 --allow-var WINMAC_MY_PR_EXP --strict | grep -q 'overrides=1 fallbacks=0 warnings=0'

# 8. JSON and TOML output formats + resolve-run.sh --dry-run.
json_out=$(env -i PATH="$PATH" "$bin" config --effective --host gpu=apple10,ram=24,macos=27 --profile bench-seriesx-1440p-nofg --format json)
printf '%s\n' "$json_out" | python3 -m json.tool >/dev/null
toml_out=$(env -i PATH="$PATH" "$bin" config --effective --host gpu=apple10,ram=24,macos=27 --profile bench-seriesx-1440p-nofg --format toml)
printf '%s\n' "$toml_out" | grep -q 'frame_generation = false'
dry_out=$(env -i PATH="$PATH" WINMAC_BIN="$bin" sh "$REPO/tools/macos/resolve-run.sh" --dry-run --profile seriesx-1440p-rt --host gpu=apple9,ram=64,macos=27,runtime=arm64-crossarch --strict)
printf '%s\n' "$dry_out" | grep -q '^winmac-run: profile=seriesx-1440p-rt '

echo "config-resolver.sh: passed"
