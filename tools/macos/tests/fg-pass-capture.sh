#!/bin/sh
# Verifies Metal 3 render-pass depth/MV capture for MetalFX Frame Generation
# (WINMAC_METALFX_FG_PASS_CAPTURE=1): full bridge build + live Metal 3 pass-tracking
# and pre-overwrite detection test without title files.
set -eu
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

WINCC="${WINDOWS_CC:-$(command -v x86_64-w64-mingw32-gcc 2>/dev/null || echo /opt/homebrew/bin/x86_64-w64-mingw32-gcc)}"
if [ -x "$WINCC" ]; then
    sh "$ROOT/tools/macos/metal-bridge.sh" "$TMP/out" "$WINCC"
fi

cat > "$TMP/fg_pass_test.m" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef uint64_t u64;
#ifndef WINMAC_HAVE_MTL4
#define WINMAC_HAVE_MTL4 0
#endif
static id<MTLDevice> device;
static id<MTLCommandQueue> queue;
static id<MTLFence> fence;
static id<MTLTexture> fg_depth_r32f, fg_motion_snap;
static u64 fg_depth_w, fg_depth_h, fg_depth_fmt, fg_depth_usage;
static u64 fg_mv_w, fg_mv_h, fg_mv_fmt, fg_mv_usage;
static NSUInteger fg_snap_w, fg_snap_h;
static float fg_snap_mv_sx, fg_snap_mv_sy, fg_snap_near, fg_snap_far, fg_snap_fov, fg_snap_dt;
static int fg_snap_depth_rev, fg_snap_reset;
static _Atomic int fg_snap_valid;
static int fg_mv_scale_custom;
static float fg_mv_sx = 1.0f, fg_mv_sy = 1.0f;
struct fg_snap_args { uint32_t w; uint32_t h; float mv_sx; float mv_sy; uint32_t depth_rev; uint32_t clean; };
static int test_fg_clean = 1;
static int fg_clean(void) { return test_fg_clean; }
static int mfx_fg_sky_dilate_enabled(void) { return 1; }
static id<MTLComputePipelineState> mfx_fg_snap_pipeline(int r) { (void)r; return nil; }
static id<MTLTexture> mfx_ensure_private_tex(
    __strong id<MTLTexture> *s, u64 *w, u64 *h, u64 *f, u64 *u,
    NSUInteger nw, NSUInteger nh, MTLPixelFormat nf, MTLTextureUsage nu, NSMutableArray *r) {
    (void)s; (void)w; (void)h; (void)f; (void)u; (void)nw; (void)nh; (void)nf; (void)nu; (void)r;
    return nil;
}
static id g_objs[16];
#define OBJ(h) g_objs[(h)]
static BOOL fg_project_enabled, fg_project_failed;
static id<MTLComputePipelineState> fg_risk_pso;
static id<MTLBuffer> fg_motion_risk(id<MTLComputeCommandEncoder> e, id<MTLTexture> m, float sx, float sy) {
    (void)e; (void)m; (void)sx; (void)sy; return nil;
}
static void fg_motion_result(BOOL fast) { (void)fast; }

#include "fg-pass-capture.h"

int main(void) {
    @autoreleasepool {
        device = MTLCreateSystemDefaultDevice();
        if (!device) { fprintf(stderr, "no Metal device\n"); return 1; }
        if (!fg_pass_capture_enabled()) { fprintf(stderr, "fg_pass_capture_enabled was 0\n"); return 2; }
        const char *expect_s = getenv("EXPECT_CLEAN");
        if (expect_s && expect_s[0]) {
            uint32_t expect = (uint32_t)strtoul(expect_s, NULL, 10);
            test_fg_clean = 1;
            if (fg_pass_clean_mode() != expect) {
                fprintf(stderr, "fg_pass_clean_mode()=%u expected %u\n", fg_pass_clean_mode(), expect);
                return 10;
            }
            test_fg_clean = 0;
            if (fg_pass_clean_mode() != 0u) {
                fprintf(stderr, "fg_pass_clean_mode()=%u expected 0 when fg_clean()==0\n", fg_pass_clean_mode());
                return 11;
            }
            test_fg_clean = 1;
        }

        MTLTextureDescriptor *dd = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:640 height:360 mipmapped:NO];
        dd.storageMode = MTLStorageModePrivate;
        dd.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
        id<MTLTexture> dtex = [device newTextureWithDescriptor:dd];

        MTLTextureDescriptor *md = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRG16Float width:640 height:360 mipmapped:NO];
        md.storageMode = MTLStorageModePrivate;
        md.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
        id<MTLTexture> mtex = [device newTextureWithDescriptor:md];
        if (!dtex || !mtex) return 3;
        g_objs[1] = mtex;
        g_objs[2] = dtex;

        // Metal 3 render pass descriptor tracking + reverse-Z inference.
        MTLRenderPassDescriptor *p3 = [MTLRenderPassDescriptor renderPassDescriptor];
        p3.colorAttachments[0].texture = mtex;
        p3.colorAttachments[0].loadAction = MTLLoadActionClear;
        p3.colorAttachments[0].storeAction = MTLStoreActionStore;
        p3.depthAttachment.texture = dtex;
        p3.depthAttachment.loadAction = MTLLoadActionClear;
        p3.depthAttachment.storeAction = MTLStoreActionStore;
        p3.depthAttachment.clearDepth = 0.0;
        fg_pass_note_m3_pass(p3, (1u << 0) | FG_DEPTH_WRITE, fg_pass_reverse_for_compare(MTLCompareFunctionGreaterEqual));
        struct fg_pass_targets *found = fg_pass_find_targets(nil);
        if (!found || found->depth != dtex || found->motion != mtex || found->depth_reversed != 1
            || !atomic_load(&fg_pass_ready)) {
            fprintf(stderr, "Metal 3 pass capture failed to record (depth, motion)\n");
            return 4;
        }
        fg_pass_populate_snap_meta(found, 1);
        if (fg_snap_near != 0.1f || fg_snap_far != 10000.0f || fg_snap_fov != 45.0f
            || fg_snap_depth_rev != 1 || fg_snap_from_pass != 1) {
            fprintf(stderr, "fg_pass_populate_snap_meta(rev=1) mismatch: near=%.3f far=%.1f fov=%.1f rev=%d\n",
                    fg_snap_near, fg_snap_far, fg_snap_fov, fg_snap_depth_rev);
            return 12;
        }
        fg_pass_populate_snap_meta(found, 0);
        if (fg_snap_near != 0.1f || fg_snap_far != 1000.0f || fg_snap_fov != 45.0f
            || fg_snap_depth_rev != 0 || fg_snap_from_pass != 1) {
            fprintf(stderr, "fg_pass_populate_snap_meta(rev=0) mismatch: near=%.3f far=%.1f fov=%.1f rev=%d\n",
                    fg_snap_near, fg_snap_far, fg_snap_fov, fg_snap_depth_rev);
            return 13;
        }

        // Pre-overwrite detection: incoming K_PASS clearing mtex (loadAction=1=Clear, storeAction=0=Store).
        u64 kp[52];
        memset(kp, 0, sizeof(kp));
        kp[0] = 1; // motion handle
        kp[2] = 1; // load=Clear, store=Store
        struct fg_pass_targets *ow = NULL;
        if (!fg_pass_will_overwrite(kp, &ow) || ow != found) {
            fprintf(stderr, "fg_pass_will_overwrite missed motion clear\n");
            return 5;
        }

        // Depth-less post-FX RG16Float pass must NOT overwrite an already-paired (depth, motion) slot.
        id<MTLTexture> mtex2 = [device newTextureWithDescriptor:md];
        if (!mtex2) return 14;
        MTLRenderPassDescriptor *p3_post = [MTLRenderPassDescriptor renderPassDescriptor];
        p3_post.colorAttachments[0].texture = mtex2;
        p3_post.colorAttachments[0].loadAction = MTLLoadActionClear;
        p3_post.colorAttachments[0].storeAction = MTLStoreActionStore;
        fg_pass_note_m3_pass(p3_post, (1u << 0), -1);
        if (fg_pass_find_targets(nil)->motion != mtex) {
            fprintf(stderr, "depth-less post-FX RG16Float pass clobbered paired motion slot\n");
            return 15;
        }
        // A pass with depth attached (even read-only) may still update motion.
        p3_post.depthAttachment.texture = dtex;
        p3_post.depthAttachment.loadAction = MTLLoadActionLoad;
        p3_post.depthAttachment.storeAction = MTLStoreActionStore;
        fg_pass_note_m3_pass(p3_post, (1u << 0), -1);
        if (fg_pass_find_targets(nil)->motion != mtex2) {
            fprintf(stderr, "depth-attached RG16Float pass failed to update motion slot\n");
            return 16;
        }
        fg_pass_reset_frame();
        if (atomic_load(&fg_pass_ready) || fg_pass_find_targets(nil) != NULL) {
            fprintf(stderr, "fg_pass_reset_frame did not clear state\n");
            return 6;
        }

        // Placement-heap aliasing, texture-view continuation/clear, and upscaled K_PASS transition.
        MTLTextureDescriptor *hdd = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatDepth32Float width:1280 height:720 mipmapped:NO];
        hdd.storageMode = MTLStorageModePrivate;
        hdd.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
        MTLTextureDescriptor *hmd = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRG16Float width:1280 height:720 mipmapped:NO];
        hmd.storageMode = MTLStorageModePrivate;
        hmd.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
        MTLTextureDescriptor *hcd = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm width:1280 height:720 mipmapped:NO];
        hcd.storageMode = MTLStorageModePrivate;
        hcd.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
        MTLTextureDescriptor *hsd = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm width:640 height:360 mipmapped:NO];
        hsd.storageMode = MTLStorageModePrivate;
        hsd.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;

        MTLSizeAndAlign sa_d = [device heapTextureSizeAndAlignWithDescriptor:hdd];
        MTLSizeAndAlign sa_m = [device heapTextureSizeAndAlignWithDescriptor:hmd];
        MTLSizeAndAlign sa_c = [device heapTextureSizeAndAlignWithDescriptor:hcd];
        MTLSizeAndAlign sa_s = [device heapTextureSizeAndAlignWithDescriptor:hsd];
        NSUInteger off_m = (sa_d.size + sa_m.align - 1) & ~(sa_m.align - 1);
        NSUInteger off_m_aligned = (off_m + sa_c.align - 1) & ~(sa_c.align - 1);
        NSUInteger end_dm = off_m_aligned + (sa_m.size > sa_c.size ? sa_m.size : sa_c.size);
        if (sa_c.size > end_dm) end_dm = sa_c.size;
        NSUInteger off_disjoint = (end_dm + sa_s.align - 1) & ~(sa_s.align - 1);

        MTLHeapDescriptor *heap_desc = [MTLHeapDescriptor new];
        heap_desc.type = MTLHeapTypePlacement;
        heap_desc.storageMode = MTLStorageModePrivate;
        heap_desc.size = off_disjoint + sa_s.size + 65536;
        id<MTLHeap> heap = [device newHeapWithDescriptor:heap_desc];
        if (!heap) { fprintf(stderr, "failed to create placement heap\n"); return 17; }

        id<MTLTexture> hd = [heap newTextureWithDescriptor:hdd offset:0];
        id<MTLTexture> hm = [heap newTextureWithDescriptor:hmd offset:off_m_aligned];
        id<MTLTexture> halias_m = [heap newTextureWithDescriptor:hcd offset:off_m_aligned];
        id<MTLTexture> halias_d = [heap newTextureWithDescriptor:hcd offset:0];
        id<MTLTexture> hdisjoint = [heap newTextureWithDescriptor:hsd offset:off_disjoint];
        id<MTLTexture> hview_m = [hm newTextureViewWithPixelFormat:MTLPixelFormatRG16Float];
        if (!hd || !hm || !halias_m || !halias_d || !hdisjoint || !hview_m) {
            fprintf(stderr, "failed to allocate placement-heap test textures\n");
            return 18;
        }
        if (fg_pass_root_tex(hview_m) != hm) { fprintf(stderr, "fg_pass_root_tex failed to unwrap view\n"); return 19; }
        if (!fg_pass_tex_aliases(hm, halias_m)) { fprintf(stderr, "fg_pass_tex_aliases missed motion heap alias\n"); return 20; }
        if (!fg_pass_tex_aliases(hd, halias_d)) { fprintf(stderr, "fg_pass_tex_aliases missed depth heap alias\n"); return 21; }
        if (fg_pass_tex_aliases(hm, hdisjoint) || fg_pass_tex_aliases(hd, hdisjoint)) {
            fprintf(stderr, "fg_pass_tex_aliases false-positive on disjoint heap texture\n");
            return 22;
        }

        g_objs[3] = hd;
        g_objs[4] = hm;
        g_objs[5] = halias_m;
        g_objs[6] = halias_d;
        g_objs[7] = hdisjoint;
        g_objs[8] = hview_m;

        MTLRenderPassDescriptor *p3_h = [MTLRenderPassDescriptor renderPassDescriptor];
        p3_h.colorAttachments[0].texture = hm;
        p3_h.colorAttachments[0].loadAction = MTLLoadActionClear;
        p3_h.colorAttachments[0].storeAction = MTLStoreActionStore;
        p3_h.depthAttachment.texture = hd;
        p3_h.depthAttachment.loadAction = MTLLoadActionClear;
        p3_h.depthAttachment.storeAction = MTLStoreActionStore;
        p3_h.depthAttachment.clearDepth = 0.0;
        fg_pass_note_m3_pass(p3_h, (1u << 0) | FG_DEPTH_WRITE, fg_pass_reverse_for_compare(MTLCompareFunctionGreaterEqual));
        struct fg_pass_targets *found_h = fg_pass_find_targets(nil);
        if (!found_h || found_h->depth != hd || found_h->motion != hm) {
            fprintf(stderr, "failed to record 1280x720 placement-heap slot\n");
            return 23;
        }

        // Disjoint Load+Store pass at internal size must NOT trigger.
        memset(kp, 0, sizeof(kp));
        kp[0] = 7; kp[2] = 0; kp[48] = 1280; kp[49] = 720; kp[51] = 1;
        if (fg_pass_will_overwrite(kp, &ow)) { fprintf(stderr, "disjoint pass false-triggered\n"); return 24; }
        // View continuation (Load+Store) of motion must NOT trigger.
        memset(kp, 0, sizeof(kp));
        kp[0] = 8; kp[2] = 0; kp[48] = 1280; kp[49] = 720; kp[51] = 1;
        if (fg_pass_will_overwrite(kp, &ow)) { fprintf(stderr, "view Load+Store continuation false-triggered\n"); return 25; }
        // View Clear+Store of motion MUST trigger.
        kp[2] = 1;
        if (!fg_pass_will_overwrite(kp, &ow) || ow != found_h) { fprintf(stderr, "view Clear+Store missed\n"); return 26; }
        // Distinct color target aliasing motion (even Load+Store) MUST trigger.
        memset(kp, 0, sizeof(kp));
        kp[0] = 5; kp[2] = 0; kp[48] = 1280; kp[49] = 720; kp[51] = 1;
        if (!fg_pass_will_overwrite(kp, &ow) || ow != found_h) { fprintf(stderr, "motion heap alias missed\n"); return 27; }
        // Distinct color target aliasing depth (even Load+Store) MUST trigger.
        kp[0] = 6;
        if (!fg_pass_will_overwrite(kp, &ow) || ow != found_h) { fprintf(stderr, "depth heap alias via color missed\n"); return 28; }
        // Distinct stencil attachment aliasing motion MUST trigger.
        memset(kp, 0, sizeof(kp));
        kp[44] = 5; kp[48] = 1280; kp[49] = 720; kp[51] = 1;
        if (!fg_pass_will_overwrite(kp, &ow) || ow != found_h) { fprintf(stderr, "motion heap alias via stencil missed\n"); return 29; }

        // Upscaled K_PASS transition: 1280x720 -> 1920x1080 color pass MUST trigger.
        memset(kp, 0, sizeof(kp));
        kp[0] = 7; kp[48] = 1920; kp[49] = 1080; kp[51] = 1;
        if (!fg_pass_will_overwrite(kp, &ow) || ow != found_h) { fprintf(stderr, "upscaled 1920x1080 K_PASS missed\n"); return 30; }
        // Depth-only 2048x2048 shadow map must NOT trigger.
        memset(kp, 0, sizeof(kp));
        kp[40] = 7; kp[48] = 2048; kp[49] = 2048; kp[51] = 1;
        if (fg_pass_will_overwrite(kp, &ow)) { fprintf(stderr, "depth-only 2048x2048 shadow pass false-triggered\n"); return 31; }
        // Square 2048x2048 color atlas (aspect mismatch) must NOT trigger.
        memset(kp, 0, sizeof(kp));
        kp[0] = 7; kp[48] = 2048; kp[49] = 2048; kp[51] = 1;
        if (fg_pass_will_overwrite(kp, &ow)) { fprintf(stderr, "square 2048x2048 color atlas false-triggered\n"); return 32; }
        // Layered 1920x1080 pass (o[51] > 1) must NOT trigger.
        memset(kp, 0, sizeof(kp));
        kp[0] = 7; kp[48] = 1920; kp[49] = 1080; kp[51] = 6;
        if (fg_pass_will_overwrite(kp, &ow)) { fprintf(stderr, "layered 1920x1080 pass false-triggered\n"); return 33; }

        fg_pass_reset_frame();
        if (atomic_load(&fg_pass_ready) || fg_pass_find_targets(nil) != NULL) {
            fprintf(stderr, "fg_pass_reset_frame did not clear placement-heap state\n");
            return 34;
        }
        memset(kp, 0, sizeof(kp));
        kp[0] = 1; // motion handle
        kp[2] = 1; // load=Clear, store=Store
#if WINMAC_HAVE_MTL4
        if (@available(macOS 26.0, *)) {
            MTL4RenderPassDescriptor *p4 = [MTL4RenderPassDescriptor new];
            p4.colorAttachments[0].texture = mtex;
            p4.colorAttachments[0].loadAction = MTLLoadActionClear;
            p4.colorAttachments[0].storeAction = MTLStoreActionStore;
            p4.depthAttachment.texture = dtex;
            p4.depthAttachment.loadAction = MTLLoadActionClear;
            p4.depthAttachment.storeAction = MTLStoreActionStore;
            p4.depthAttachment.clearDepth = 0.0;
            fg_pass_note_m4_pass(p4, 640, 360, 1, (1u << 0) | FG_DEPTH_WRITE, fg_pass_reverse_for_compare(MTLCompareFunctionGreaterEqual));
            struct fg_pass_targets *found4 = fg_pass_find_targets(nil);
            if (!found4 || found4->depth != dtex || found4->motion != mtex || found4->depth_reversed != 1
                || !atomic_load(&fg_pass_ready)) {
                fprintf(stderr, "Metal 4 pass capture failed to record (depth, motion)\n");
                return 7;
            }
            struct fg_pass_targets *ow4 = NULL;
            if (!fg_pass_will_overwrite(kp, &ow4) || ow4 != found4) {
                fprintf(stderr, "Metal 4 fg_pass_will_overwrite missed motion clear\n");
                return 8;
            }
            fg_pass_reset_frame();
            if (atomic_load(&fg_pass_ready) || fg_pass_find_targets(nil) != NULL) {
                fprintf(stderr, "Metal 4 fg_pass_reset_frame did not clear state\n");
                return 9;
            }
        }
#endif
        return 0;
    }
}
OBJC

/usr/bin/clang -arch arm64 -mmacosx-version-min=15.0 -O2 -fobjc-arc -Wall -Wno-unused-function \
    -Werror=unguarded-availability-new -iquote "$ROOT/tools/metal/bridge" \
    -framework Foundation -framework Metal -x objective-c "$TMP/fg_pass_test.m" -o "$TMP/fg_pass_test"

WINMAC_METALFX_FG_PASS_CAPTURE=1 WINMAC_METALFX_FG_PRESERVE=1 EXPECT_CLEAN=2 "$TMP/fg_pass_test"
WINMAC_METALFX_FG_PASS_CAPTURE=1 WINMAC_METALFX_FG_PRESERVE=0 EXPECT_CLEAN=1 "$TMP/fg_pass_test"
WINMAC_METALFX_FG_PASS_CAPTURE=1 EXPECT_CLEAN=1 "$TMP/fg_pass_test"

/usr/bin/clang -arch arm64 -mmacosx-version-min=15.0 -DWINMAC_HAVE_MTL4=1 -O2 -fobjc-arc -Wall -Wno-unused-function \
    -Werror=unguarded-availability-new -iquote "$ROOT/tools/metal/bridge" \
    -framework Foundation -framework Metal -x objective-c "$TMP/fg_pass_test.m" -o "$TMP/fg_pass_test_m4"
WINMAC_METALFX_FG_PASS_CAPTURE=1 WINMAC_METALFX_FG_PRESERVE=1 EXPECT_CLEAN=2 "$TMP/fg_pass_test_m4"
WINMAC_METALFX_FG_PASS_CAPTURE=1 WINMAC_METALFX_FG_PRESERVE=0 EXPECT_CLEAN=1 "$TMP/fg_pass_test_m4"
WINMAC_METALFX_FG_PASS_CAPTURE=1 EXPECT_CLEAN=1 "$TMP/fg_pass_test_m4"
echo "FG render-pass capture checks passed"
