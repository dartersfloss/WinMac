#!/bin/sh
# Live host test for opt-in heap-backed raytracing acceleration structures
# (WINMAC_METAL_AS_HEAP=1, tools/metal/bridge/heap-pools.h).
set -eu

ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/winmac-as-heap.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT

WINMAC_BRIDGE_ARCH=arm64 sh "$ROOT/tools/macos/metal-bridge.sh" "$TMP/out" none >/dev/null

{
    cat <<'HDR'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <dlfcn.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
typedef uint64_t u64;
HDR
    sed -n '/^#define ABI /p; /^struct init_args /p; /^struct release_args /p; /^struct submit_args /p; /^struct wait_args /p; /^struct structure_args /p' "$ROOT/tools/macos/metal-bridge.sh"
    sed -n '/^struct memory_args /p' "$ROOT/tools/metal/bridge/heap-pools.h"
    cat <<'OBJC'
int main(int argc, char **argv) {
    @autoreleasepool {
        if (argc != 2) return 2;
        void *lib = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
        if (!lib) { fprintf(stderr, "dlopen failed: %s\n", dlerror()); return 3; }
        uint32_t (**calls)(void *) = dlsym(lib, "__wine_unix_call_funcs");
        if (!calls) return 4;

        _Atomic u64 comp = 0, errs = 0, gpu_ns = 0;
        struct init_args ia;
        memset(&ia, 0, sizeof(ia));
        ia.abi = ABI;
        ia.completion = (u64)(uintptr_t)&comp;
        ia.errors = (u64)(uintptr_t)&errs;
        ia.gpu_ns = (u64)(uintptr_t)&gpu_ns;
        if (calls[0](&ia) || !ia.ok) { fprintf(stderr, "init failed: %s\n", ia.err); return 5; }

        // Commit initial residency with a no-op barrier submit.
        u64 bar = 2ull | (1ull << 16);
        struct submit_args sa = { .stream = (u64)(uintptr_t)&bar, .words = 1 };
        if (calls[7](&sa) || !sa.ok) return 6;
        struct wait_args wa = { .serial = sa.serial, .timeout_ms = 5000 };
        calls[8](&wa);

        struct memory_args m0 = { .detail = 1 };
        calls[20](&m0);

        u64 handles[8] = {0};
        u64 res_after_first = 0;
        for (int i = 0; i < 8; i++) {
            struct structure_args a = { .op = 1, .size = 65536 };
            if (calls[22](&a) || !a.ok || !a.handle || !a.resource_id) {
                fprintf(stderr, "structure alloc[%d] failed\n", i);
                return 7;
            }
            handles[i] = a.handle;
            // Flush residency via barrier submit so allocatedSize reflects committed set.
            struct submit_args sb = { .stream = (u64)(uintptr_t)&bar, .words = 1 };
            if (calls[7](&sb) || !sb.ok) return 8;
            struct wait_args wb = { .serial = sb.serial, .timeout_ms = 5000 };
            calls[8](&wb);
            struct memory_args mi = { .detail = 1 };
            calls[20](&mi);
            if (i == 0) {
                res_after_first = mi.resident;
                if (res_after_first < m0.resident + (16ull << 20)) {
                    fprintf(stderr, "expected >=16 MiB AS heap growth: %llu -> %llu\n", m0.resident, res_after_first);
                    return 9;
                }
            } else if (mi.resident != res_after_first) {
                fprintf(stderr, "AS alloc[%d] grew residency unexpectedly: %llu != %llu\n", i, mi.resident, res_after_first);
                return 10;
            }
        }

        for (int i = 0; i < 8; i++) {
            struct release_args ra = { .handle = handles[i] };
            calls[5](&ra);
        }
        printf("as-heap: PASS (base=%llu after1=%llu, 8 ASes packed in 1 16MiB heap)\n", m0.resident, res_after_first);
        return 0;
    }
}
OBJC
} > "$TMP/test.m"

/usr/bin/clang -arch arm64 -O2 -fobjc-arc -framework Foundation -framework Metal \
    -x objective-c "$TMP/test.m" -o "$TMP/test"

MTL_DEBUG_LAYER=1 WINMAC_METAL_AS_HEAP=1 WINMAC_METAL_AS_HEAP_MB=16 WINMAC_METAL_NO_CACHE=1 \
    "$TMP/test" "$TMP/out/arm64-unix/winmac_metal.dylib"
