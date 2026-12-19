#!/bin/sh
# Live macOS 26+ host regression test for Metal 4 render PSO deduplication
# across depth/stencil format variants (MTL4RenderPipelineDescriptor omits
# depthAttachmentPixelFormat / stencilAttachmentPixelFormat).
set -eu

REPO="$(cd "$(dirname "$0")/../../.." && pwd)"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/winmac-mtl4-pso-dedup.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT

cat > "$TMP/test.m" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <assert.h>
#include <objc/message.h>
#include <os/lock.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

typedef uint64_t u64;
#define WINMAC_HAVE_MTL4 1

static id<MTLDevice> device;
static void say_memory(const char *when) { (void)when; }
static u64 now_ns(void) { return 0; }

#include "mtl4-pipeline.h"

int main(void) {
    @autoreleasepool {
        device = MTLCreateSystemDefaultDevice();
        if (!device) {
            fprintf(stderr, "mtl4-pso-dedup: no Metal device\n");
            return 1;
        }
        if (@available(macOS 26.0, *)) {
            if (![device respondsToSelector:@selector(newCompilerWithDescriptor:error:)]
                || ![device supportsFamily:(MTLGPUFamily)5002]) {
                fprintf(stderr, "mtl4-pso-dedup: Metal 4 unavailable; skipping\n");
                return 0;
            }
            NSError *err = nil;
            MTL4CompilerDescriptor *cd = [MTL4CompilerDescriptor new];
            id<MTL4Compiler> comp = [device newCompilerWithDescriptor:cd error:&err];
            if (!comp) {
                fprintf(stderr, "mtl4-pso-dedup: newCompiler failed: %s\n", err.localizedDescription.UTF8String ?: "?");
                return 2;
            }
            mtl4_compiler_active = 1;
            mtl4_slot_count = 1;
            mtl4_compilers[ARCHIVE_KIND_RENDER][0] = comp;
            pthread_rwlock_init(&mtl4_slot_rwlock[ARCHIVE_KIND_RENDER][0], NULL);

            NSString *src =
                @"#include <metal_stdlib>\n"
                 "using namespace metal;\n"
                 "vertex float4 vmain(uint id [[vertex_id]]) {\n"
                 "  float2 p[3] = { float2(-1,-1), float2(3,-1), float2(-1,3) };\n"
                 "  return float4(p[id % 3], 0.5, 1.0);\n"
                 "}\n"
                 "fragment float4 fmain() { return float4(1, 0, 0, 1); }\n";
            id<MTLLibrary> lib = [device newLibraryWithSource:src options:nil error:&err];
            assert(lib != nil);

            struct converted_fn vfn = { .lib = lib, .entry = @"vmain" };
            struct converted_fn ffn = { .lib = lib, .entry = @"fmain" };

            u64 colors_bgra[8] = { (u64)MTLPixelFormatBGRA8Unorm, 0 };
            u64 colors_rgba[8] = { (u64)MTLPixelFormatRGBA8Unorm, 0 };
            u64 colors_f16[8]  = { (u64)MTLPixelFormatRGBA16Float, 0 };
            u64 blend_none[8]  = { (u64)MTLColorWriteMaskAll << 27, 0 };
            u64 blend_unused[8] = { (u64)MTLColorWriteMaskAll << 27, (u64)MTLColorWriteMaskAll << 27, 0 };
            const u64 blend_over[8] = {
                1 | ((u64)MTLBlendFactorOne << 1) | ((u64)MTLBlendFactorOneMinusSourceAlpha << 6)
                  | ((u64)MTLBlendFactorOne << 14) | ((u64)MTLBlendFactorOneMinusSourceAlpha << 19)
                  | ((u64)MTLColorWriteMaskAll << 27),
                0
            };
            const char fake_vs[] = "vs-blob-1";
            const char fake_fs[] = "fs-blob-1";

            // Same shader + color target, differing only in DSV format (or unused blend slot) -> identical dedup key.
            NSData *k_d32 = mtl4_render_pso_dedup_key(
                1, fake_vs, sizeof(fake_vs), NULL, 0, fake_fs, sizeof(fake_fs),
                colors_bgra, blend_none, 1, 0, 0, 0, (u64)MTLPrimitiveTopologyClassTriangle, 0, 0, NULL, 0);
            NSData *k_d32s8 = mtl4_render_pso_dedup_key(
                1, fake_vs, sizeof(fake_vs), NULL, 0, fake_fs, sizeof(fake_fs),
                colors_bgra, blend_unused, 1, 0, 0, 0, (u64)MTLPrimitiveTopologyClassTriangle, 0, 0, NULL, 0);
            NSData *k_f16 = mtl4_render_pso_dedup_key(
                1, fake_vs, sizeof(fake_vs), NULL, 0, fake_fs, sizeof(fake_fs),
                colors_f16, blend_none, 1, 0, 0, 0, (u64)MTLPrimitiveTopologyClassTriangle, 0, 0, NULL, 0);
            // FG UI composite (fg_comp=1) vs depth-bound 3D translucent (fg_comp=0) must NOT alias.
            NSData *k_fg_hud = mtl4_render_pso_dedup_key(
                1, fake_vs, sizeof(fake_vs), NULL, 0, fake_fs, sizeof(fake_fs),
                colors_rgba, blend_over, 1, 0, 0, 1, (u64)MTLPrimitiveTopologyClassTriangle, 0, 0, NULL, 0);
            NSData *k_fg_3d = mtl4_render_pso_dedup_key(
                1, fake_vs, sizeof(fake_vs), NULL, 0, fake_fs, sizeof(fake_fs),
                colors_rgba, blend_over, 1, 0, 0, 0, (u64)MTLPrimitiveTopologyClassTriangle, 0, 0, NULL, 0);
            assert([k_d32 isEqualToData:k_d32s8]);
            assert(![k_d32 isEqualToData:k_f16]);
            assert(![k_fg_hud isEqualToData:k_fg_3d]);

            // First build: cache miss -> compiles real Metal 4 PSO.
            assert(mtl4_pso_cache_get(k_d32) == nil);
            MTL4RenderPipelineDescriptor *d4 = [MTL4RenderPipelineDescriptor new];
            d4.vertexFunctionDescriptor = mtl4_fn_desc(&vfn);
            d4.fragmentFunctionDescriptor = mtl4_fn_desc(&ffn);
            mtl4_fill_color_attachments(d4.colorAttachments, colors_bgra, blend_none);
            d4.rasterSampleCount = 1;
            d4.rasterizationEnabled = YES;
            d4.inputPrimitiveTopology = MTLPrimitiveTopologyClassTriangle;
            id<MTLRenderPipelineState> pso1 = mtl4_build_render_pipeline_dedup(
                ARCHIVE_KIND_RENDER, "render-mtl4", k_d32, d4, &err);
            assert(pso1 != nil);
            assert(atomic_load(&mtl4_pso_dedup_hits) == 0);

            // Second lookup (different DSV format + unused blend slot): cache hit -> exact same PSO pointer!
            id<MTLRenderPipelineState> pso2 = mtl4_pso_cache_get(k_d32s8);
            assert(pso2 == pso1);
            assert(atomic_load(&mtl4_pso_dedup_hits) == 1);

            // Different color format must miss.
            assert(mtl4_pso_cache_get(k_f16) == nil);

            // FG UI composite vs depth-bound 3D RGBA8Unorm premultiplied-alpha must produce distinct PSOs.
            MTL4RenderPipelineDescriptor *d4_hud = [MTL4RenderPipelineDescriptor new];
            d4_hud.vertexFunctionDescriptor = mtl4_fn_desc(&vfn);
            d4_hud.fragmentFunctionDescriptor = mtl4_fn_desc(&ffn);
            mtl4_fill_color_attachments(d4_hud.colorAttachments, colors_rgba, blend_over);
            d4_hud.rasterSampleCount = 1;
            d4_hud.rasterizationEnabled = YES;
            d4_hud.inputPrimitiveTopology = MTLPrimitiveTopologyClassTriangle;
            id<MTLRenderPipelineState> pso_hud = mtl4_build_render_pipeline_dedup(
                ARCHIVE_KIND_RENDER, "render-mtl4", k_fg_hud, d4_hud, &err);
            assert(pso_hud != nil);
            assert(mtl4_pso_cache_get(k_fg_3d) == nil);
            id<MTLRenderPipelineState> pso_3d = mtl4_build_render_pipeline_dedup(
                ARCHIVE_KIND_RENDER, "render-mtl4", k_fg_3d, d4_hud, &err);
            assert(pso_3d != nil && pso_3d != pso_hud);

            // Prebuild seen-set dedup check.
            assert(!mtl4_pso_prebuild_has(k_d32));
            mtl4_pso_prebuild_mark(k_d32);
            assert(mtl4_pso_prebuild_has(k_d32s8));
            assert(!mtl4_pso_prebuild_has(k_f16));

            printf("mtl4-pso-dedup: PASS (hits=%llu)\n", (unsigned long long)atomic_load(&mtl4_pso_dedup_hits));
            return 0;
        }
        printf("mtl4-pso-dedup: SKIP (macOS < 26)\n");
        return 0;
    }
}
OBJC

/usr/bin/clang -arch arm64 -mmacosx-version-min=26.0 -O2 -fobjc-arc -Wall -Wno-unused-function \
    -iquote "$REPO/tools/metal/bridge" -x objective-c "$TMP/test.m" \
    -framework Foundation -framework Metal -o "$TMP/test"
"$TMP/test"
