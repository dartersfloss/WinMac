#!/bin/sh
# Live macOS 26+ host regression test for opt-in Metal 4 flexible render/mesh
# pipeline specialization (WINMAC_METAL_MTL4_FLEX_PSO=1) and `-flx1` archive isolation.
set -eu

REPO="$(cd "$(dirname "$0")/../../.." && pwd)"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/winmac-mtl4-flex-pso.XXXXXX")"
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
        assert(device != nil);
        if (@available(macOS 26.0, *)) {
            if (![device respondsToSelector:@selector(newCompilerWithDescriptor:error:)]
                || ![device supportsFamily:(MTLGPUFamily)5002]) {
                printf("mtl4-flex-pso: SKIP (Metal 4 unavailable)\n");
                return 0;
            }
            assert(mtl4_flex_pso_on() == 1);

            NSError *err = nil;
            MTL4PipelineDataSetSerializerDescriptor *sd = [MTL4PipelineDataSetSerializerDescriptor new];
            sd.configuration = MTL4PipelineDataSetSerializerConfigurationCaptureBinaries;
            id<MTL4PipelineDataSetSerializer> ser = [device newPipelineDataSetSerializerWithDescriptor:sd];
            MTL4CompilerDescriptor *cd = [MTL4CompilerDescriptor new];
            cd.pipelineDataSetSerializer = ser;
            id<MTL4Compiler> comp = [device newCompilerWithDescriptor:cd error:&err];
            assert(comp != nil);

            mtl4_compiler_active = 1;
            mtl4_slot_count = 1;
            mtl4_compilers[ARCHIVE_KIND_RENDER][0] = comp;
            mtl4_serializers[ARCHIVE_KIND_RENDER][0] = ser;
            pthread_rwlock_init(&mtl4_slot_rwlock[ARCHIVE_KIND_RENDER][0], NULL);

            NSString *src =
                @"#include <metal_stdlib>\nusing namespace metal;\n"
                 "vertex float4 vmain(uint id [[vertex_id]]) {\n"
                 "  float2 p[3] = { float2(-1,-1), float2(3,-1), float2(-1,3) };\n"
                 "  return float4(p[id % 3], 0.5, 1.0);\n"
                 "}\n"
                 "fragment float4 fmain() { return float4(0.5, 0.25, 0.75, 1.0); }\n";
            id<MTLLibrary> lib = [device newLibraryWithSource:src options:nil error:&err];
            assert(lib != nil);
            struct converted_fn vfn = { .lib = lib, .entry = @"vmain" };
            struct converted_fn ffn = { .lib = lib, .entry = @"fmain" };

            const char fake_vs[] = "flex-vs-1";
            const char fake_fs[] = "flex-fs-1";
            u64 c_bgra[8] = { (u64)MTLPixelFormatBGRA8Unorm, 0 };
            u64 c_f16[8]  = { (u64)MTLPixelFormatRGBA16Float, 0 };
            u64 c_rgba[8] = { (u64)MTLPixelFormatRGBA8Unorm, 0 };
            NSData *k1 = mtl4_flex_base_key(1, fake_vs, sizeof(fake_vs), NULL, 0, fake_fs, sizeof(fake_fs),
                c_bgra, 1, 0, (u64)MTLPrimitiveTopologyClassTriangle, 0, 0, NULL, 0);
            NSData *k2 = mtl4_flex_base_key(1, fake_vs, sizeof(fake_vs), NULL, 0, fake_fs, sizeof(fake_fs),
                c_f16, 1, 0, (u64)MTLPrimitiveTopologyClassTriangle, 0, 0, NULL, 0);
            assert([k1 isEqualToData:k2]);

            // Variant 1: BGRA8Unorm + alpha blend -> compiles flexible base + specializes.
            MTL4RenderPipelineDescriptor *d1 = [MTL4RenderPipelineDescriptor new];
            d1.vertexFunctionDescriptor = mtl4_fn_desc(&vfn);
            d1.fragmentFunctionDescriptor = mtl4_fn_desc(&ffn);
            d1.colorAttachments[0].pixelFormat = MTLPixelFormatBGRA8Unorm;
            d1.colorAttachments[0].blendingState = MTL4BlendStateEnabled;
            d1.colorAttachments[0].sourceRGBBlendFactor = MTLBlendFactorSourceAlpha;
            d1.colorAttachments[0].destinationRGBBlendFactor = MTLBlendFactorOneMinusSourceAlpha;
            d1.colorAttachments[0].rgbBlendOperation = MTLBlendOperationAdd;
            d1.colorAttachments[0].sourceAlphaBlendFactor = MTLBlendFactorOne;
            d1.colorAttachments[0].destinationAlphaBlendFactor = MTLBlendFactorZero;
            d1.colorAttachments[0].alphaBlendOperation = MTLBlendOperationAdd;
            d1.colorAttachments[0].writeMask = MTLColorWriteMaskAll;
            d1.rasterSampleCount = 1;
            d1.rasterizationEnabled = YES;
            d1.inputPrimitiveTopology = MTLPrimitiveTopologyClassTriangle;
            id<MTLRenderPipelineState> p1 = mtl4_build_render_pipeline_flex(ARCHIVE_KIND_RENDER, "render-mtl4", d1, k1, c_bgra, 0, &err);
            assert(p1 != nil);
            assert(atomic_load(&mtl4_flex_spec_ok) == 1);
            assert(atomic_load(&mtl4_flex_fallbacks) == 0);

            // Variant 2: RGBA16Float + blend disabled -> hits in-memory flexible base + specializes.
            MTL4RenderPipelineDescriptor *d2 = [d1 copy];
            d2.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA16Float;
            d2.colorAttachments[0].blendingState = MTL4BlendStateDisabled;
            id<MTLRenderPipelineState> p2 = mtl4_build_render_pipeline_flex(ARCHIVE_KIND_RENDER, "render-mtl4", d2, k2, c_f16, 0, &err);
            assert(p2 != nil && p2 != p1);
            assert(atomic_load(&mtl4_flex_base_hits) == 1);
            assert(atomic_load(&mtl4_flex_spec_ok) == 2);
            assert(atomic_load(&mtl4_flex_fallbacks) == 0);

            // Serialize flexible base to archive, clear in-memory base cache, and reload from archive!
            NSString *tmpPath = [NSString stringWithFormat:@"%s/flex.metallib", getenv("FLEX_TMP")];
            NSURL *url = [NSURL fileURLWithPath:tmpPath];
            BOOL saved = [ser serializeAsArchiveAndFlushToURL:url error:&err];
            assert(saved);
            id<MTL4Archive> arc = [device newArchiveWithURL:url error:&err];
            assert(arc != nil);
            read_mtl4_archives_by_kind[ARCHIVE_KIND_RENDER] = @[arc];
            os_unfair_lock_lock(&mtl4_flex_lock);
            [mtl4_flex_bases removeAllObjects];
            os_unfair_lock_unlock(&mtl4_flex_lock);

            MTL4RenderPipelineDescriptor *d3 = [d2 copy];
            d3.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA8Unorm;
            id<MTLRenderPipelineState> p3 = mtl4_build_render_pipeline_flex(ARCHIVE_KIND_RENDER, "render-mtl4", d3, k2, c_rgba, 0, &err);
            assert(p3 != nil && p3 != p1 && p3 != p2);
            assert(atomic_load(&mtl4_flex_spec_ok) == 3);
            assert(atomic_load(&mtl4_flex_fallbacks) == 0);

            printf("mtl4-flex-pso: PASS (base_hits=%llu spec_ok=%llu fallbacks=%llu, archive reload verified)\n",
                (unsigned long long)atomic_load(&mtl4_flex_base_hits),
                (unsigned long long)atomic_load(&mtl4_flex_spec_ok),
                (unsigned long long)atomic_load(&mtl4_flex_fallbacks));
            return 0;
        }
        printf("mtl4-flex-pso: SKIP (macOS < 26)\n");
        return 0;
    }
}
OBJC

/usr/bin/clang -arch arm64 -mmacosx-version-min=26.0 -O2 -fobjc-arc -Wall -Wno-unused-function \
    -iquote "$REPO/tools/metal/bridge" -x objective-c "$TMP/test.m" \
    -framework Foundation -framework Metal -o "$TMP/test"
MTL_DEBUG_LAYER=1 WINMAC_METAL_MTL4_FLEX_PSO=1 FLEX_TMP="$TMP" "$TMP/test"
