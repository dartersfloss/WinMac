#!/bin/sh
# Verifies fg-ui-split.h K_COPY_TEXTURE destination operand handling (o[9] texture,
# o[10] destinationSlice) against a real Metal device without title files.
set -eu
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

cat > "$TMP/fg_ui_split_test.m" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

typedef uint64_t u64;
enum {
    K_BARRIER = 1,
    K_COPY = 2,
    K_UPLOAD = 3,
    K_DOWNLOAD = 4,
    K_FILL = 5,
    K_COPY_TEXTURE = 6,
    K_RENDER_PIPELINE = 7,
    K_DRAW = 8,
    K_END_PASS = 9,
    K_RASTER = 10,
    K_BLEND_COLOR = 11,
    K_STENCIL_REF = 12,
    K_ARGS = 13,
    K_VIEWPORTS = 14,
    K_SCISSORS = 15,
    K_VERTEX_BUFFERS = 16,
    K_RT_DECODE = 17,
    K_RT_POSITIONS = 18,
    K_RT_COPY = 19,
    K_RT_SIZE = 20,
    K_BUILD_BOTTOM = 21,
    K_BUILD_TOP = 22,
    K_DRAIN = 42,
    K_RESOLVE = 43,
    K_CLEAR_RECT = 44,
};

static id g_objs[8];
#define OBJ(h) ((h) < 8 ? g_objs[(h)] : nil)

#include "fg-ui-split.h"

static void make_copy_tex(u64 out[16], u64 src_h, u64 dst_h, u64 dst_slice) {
    memset(out, 0, sizeof(u64) * 16);
    out[0] = (u64)K_COPY_TEXTURE | (16ull << 16);
    out[1] = src_h;     // o[0]: source texture
    out[10] = dst_h;    // o[9]: destination texture
    out[11] = dst_slice; // o[10]: destination slice
}

int main(void) {
    @autoreleasepool {
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        if (!dev) { fprintf(stderr, "no Metal device\n"); return 1; }

        MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm
                                                                                     width:64 height:64 mipmapped:NO];
        d.storageMode = MTLStorageModePrivate;
        d.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
        d.textureType = MTLTextureType2DArray;
        d.arrayLength = 4;

        id<MTLTexture> target = [dev newTextureWithDescriptor:d];
        id<MTLTexture> other = [dev newTextureWithDescriptor:d];
        id<MTLTexture> view = [target newTextureViewWithPixelFormat:MTLPixelFormatRGBA8Unorm];
        if (!target || !other || !view) return 2;

        g_objs[1] = target;
        g_objs[2] = other;
        g_objs[3] = view;

        u64 stream[16];
        // Copy to unrelated texture, slice 0: must be allowed (0).
        make_copy_tex(stream, 1, 2, 0);
        if (fg_tail_target_write_op(target, stream, 0, 16) != 0) {
            fprintf(stderr, "FAIL: copy to other texture slice=0 was rejected\n");
            return 3;
        }
        // Copy to unrelated texture, non-zero slice 3: must be allowed (0) and not SIGSEGV.
        make_copy_tex(stream, 1, 2, 3);
        if (fg_tail_target_write_op(target, stream, 0, 16) != 0) {
            fprintf(stderr, "FAIL: copy to other texture slice=3 was rejected\n");
            return 4;
        }
        // Copy to target texture: must be flagged as K_COPY_TEXTURE.
        make_copy_tex(stream, 2, 1, 0);
        if (fg_tail_target_write_op(target, stream, 0, 16) != K_COPY_TEXTURE) {
            fprintf(stderr, "FAIL: copy to target texture was not detected\n");
            return 5;
        }
        // Copy to a view of target texture: must be flagged as K_COPY_TEXTURE.
        make_copy_tex(stream, 2, 3, 2);
        if (fg_tail_target_write_op(target, stream, 0, 16) != K_COPY_TEXTURE) {
            fprintf(stderr, "FAIL: copy to target view was not detected\n");
            return 6;
        }
        printf("fg-ui-split: PASS\n");
        return 0;
    }
}
OBJC

/usr/bin/clang -O2 -fobjc-arc -Wall -Wextra -Wno-unused-function -Werror \
    -iquote "$ROOT/tools/metal/bridge" \
    "$TMP/fg_ui_split_test.m" -framework Foundation -framework Metal -o "$TMP/fg_ui_split_test"
"$TMP/fg_ui_split_test"
