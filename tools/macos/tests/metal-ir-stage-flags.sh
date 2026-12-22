#!/bin/sh
# Check per-stage converter flags for WINMAC_METAL_BOUNDS=graphics / nobounds_compute,
# and verify configure_mode(), msc_pool_convert(), and ir_cache_key() share ir_stage_flags().
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
bridge="$root/metal-bridge.sh"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/winmac-ir-stage-flags.XXXXXX")
trap 'rm -f "$tmp/check" "$tmp/check.c"; rmdir "$tmp"' EXIT

for fn in configure_mode ir_cache_key; do
    body=$(sed -n "/^static [A-Za-z0-9_]* \**$fn(/,/^}/p" "$bridge")
    [ -n "$body" ] || { echo "metal-ir-stage-flags: $fn() not found" >&2; exit 1; }
    [ "$(printf '%s\n' "$body" | grep -c 'ir_stage_flags(')" = 1 ] ||
        { echo "metal-ir-stage-flags: $fn() does not derive flags from ir_stage_flags()" >&2; exit 1; }
    if printf '%s\n' "$body" | grep -v 'ir_stage_flags(' | grep -Eq '(^|[^a-z_.])flags (&|\|)?= '; then
        echo "metal-ir-stage-flags: $fn() mutates flags after ir_stage_flags()" >&2
        exit 1
    fi
done
grep -q 'ir_stage_flags(ir_compat_flags(), mode, ir_compute_nobounds())' "$bridge" ||
    { echo "metal-ir-stage-flags: msc_pool_convert() missing ir_stage_flags()" >&2; exit 1; }
grep -q '(!warm_ir || warm_ir_compute) ? COMPUTE_PLAIN : PLAIN' "$bridge" ||
    { echo "metal-ir-stage-flags: make_pipeline() does not select COMPUTE_PLAIN for compute only" >&2; exit 1; }
grep -q 'if (mode == PLAIN || mode == COMPUTE_PLAIN)' "$bridge" ||
    { echo "metal-ir-stage-flags: convert_as_ex() does not handle COMPUTE_PLAIN as plain" >&2; exit 1; }

{
    printf '#include <assert.h>\n#include <dispatch/dispatch.h>\n#include <stdint.h>\n#include <stdlib.h>\n#include <string.h>\n'
    awk '/^enum \{.*COMPUTE_PLAIN.*\};$/{print; exit}' "$bridge"
    sed -n '/^static int ir_compute_nobounds(/,/^}/p; /^static uint64_t ir_stage_flags(uint64_t base, int mode, int compute_nobounds)$/,/^}/p' "$bridge"
    cat <<'SRC'
#define CHECKS 1ull
int main(void)
{
    const uint64_t bases[] = {
        1 | 2 | 4 | 16 | 32 | 0x80 | 0x600,
        1 | 2 | 4 | 8 | 16 | 32 | 0x80 | 0x600,
        2 | 4 | 16 | 32 | 0x80 | 0x600,
    };
    const int graphics[] = {PLAIN, EMULATED_VERTEX, EMULATED_GEOMETRY};
    for (unsigned b = 0; b < sizeof(bases) / sizeof(bases[0]); b++) {
        uint64_t base = bases[b];
        assert(!(ir_stage_flags(base, COMPUTE_PLAIN, 1) & CHECKS));
        assert((ir_stage_flags(base, COMPUTE_PLAIN, 1) | CHECKS) == (base | CHECKS));
        assert(ir_stage_flags(base, COMPUTE_PLAIN, 0) == base);
        for (unsigned g = 0; g < sizeof(graphics) / sizeof(graphics[0]); g++) {
            assert(ir_stage_flags(base, graphics[g], 1) == base);
            assert(ir_stage_flags(base, graphics[g], 0) == base);
        }
    }

    setenv("WINMAC_METAL_BOUNDS", "graphics", 1);
    static int seen[64];
    dispatch_apply(64, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t i) {
        seen[i] = ir_compute_nobounds();
    });
    for (int i = 0; i < 64; i++) assert(seen[i] == 1);
    setenv("WINMAC_METAL_BOUNDS", "1", 1);
    assert(ir_compute_nobounds() == 1);
    return 0;
}
SRC
} > "$tmp/check.c"
${CC:-cc} -std=c11 -fblocks -Wall -Wextra -Werror -O1 "$tmp/check.c" -o "$tmp/check"
"$tmp/check"
echo "metal-ir-stage-flags: ok"
