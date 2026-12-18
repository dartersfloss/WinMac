#!/bin/sh
# Synthetic Metal 3 + Metal 4 GPU test for opt-in GPU-only K_DRAIN synchronization
# (`WINMAC_DRAIN_GPU=shared`): verifies env parsing, bridge wiring, and untracked
# producer->consumer indirect dispatch visibility across split command buffers using
# MTLSharedEvent (without carrying an intra-CB MTLFence across the event boundary on
# Metal 3, and via signalEvent/waitForEvent between commits on MTL4CommandQueue).
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
bridge="$root/metal-bridge.sh"
mtl4="$root/../metal/bridge/mtl4-cmd-submit.h"
tmp=$(mktemp -d "${TMPDIR:-/tmp}/winmac-drain-gpu-test.XXXXXX")
trap 'rm -rf "$tmp"' EXIT

# Verify bridge wiring on both Metal 3 and Metal 4 paths.
grep -Fq 'static int drain_gpu_shared_env(const char *v)' "$bridge"
grep -Fq '[_pre_cb encodeSignalEvent:drain_shared_ev value:dseq];' "$bridge"
grep -Fq '[commands encodeWaitForEvent:drain_shared_ev value:dseq];' "$bridge"
grep -Fq 'if (!skip_fence_wait) [compute waitForFence:fence];' "$bridge"
grep -Fq 'if (!skip_fence_wait) [blit waitForFence:fence];' "$bridge"
grep -Fq 'if (!skip_fence_wait) [accel waitForFence:fence];' "$bridge"
grep -Fq 'if (!skip_fence_wait) [render waitForFence:fence beforeStages:ALL_RENDER];' "$bridge"
grep -Fq '[q4 signalEvent:drain_shared_ev value:_dv];' "$mtl4"
grep -Fq '[q4 waitForEvent:drain_shared_ev value:_dv];' "$mtl4"

{
    cat <<'HEAD'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
HEAD
    sed -n '/^static int drain_gpu_shared_env(const char \*v)/,/^}/p' "$bridge"
    cat <<'BODY'

static const char *SHADER_SRC =
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "struct IndArgs { uint gx; uint gy; uint gz; uint marker; };\n"
    "kernel void fill_args(device IndArgs *args [[buffer(0)]],\n"
    "                      constant uint &iter [[buffer(1)]],\n"
    "                      uint tid [[thread_position_in_grid]]) {\n"
    "    if (tid == 0) {\n"
    "        args->gx = 4;\n"
    "        args->gy = 1;\n"
    "        args->gz = 1;\n"
    "        args->marker = 0x5A000000u | iter;\n"
    "    }\n"
    "}\n"
    "kernel void consume_indirect(device const IndArgs *args [[buffer(0)]],\n"
    "                             device uint *out [[buffer(1)]],\n"
    "                             uint gid [[threadgroup_position_in_grid]]) {\n"
    "    out[gid] = args->marker + gid;\n"
    "}\n";

int main(void)
{
    @autoreleasepool {
        // 1. Env parsing (default off; only "shared" or "1" enables).
        assert(!drain_gpu_shared_env(NULL));
        assert(!drain_gpu_shared_env(""));
        assert(!drain_gpu_shared_env("0"));
        assert(!drain_gpu_shared_env("off"));
        assert(!drain_gpu_shared_env("fence"));
        assert(drain_gpu_shared_env("shared"));
        assert(drain_gpu_shared_env("1"));

        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        assert(dev != nil);

        NSError *err = nil;
        id<MTLLibrary> lib = [dev newLibraryWithSource:[NSString stringWithUTF8String:SHADER_SRC]
                                               options:nil
                                                 error:&err];
        assert(lib != nil && err == nil);
        id<MTLFunction> f_fill = [lib newFunctionWithName:@"fill_args"];
        id<MTLFunction> f_cons = [lib newFunctionWithName:@"consume_indirect"];
        assert(f_fill && f_cons);
        id<MTLComputePipelineState> p_fill = [dev newComputePipelineStateWithFunction:f_fill error:&err];
        id<MTLComputePipelineState> p_cons = [dev newComputePipelineStateWithFunction:f_cons error:&err];
        assert(p_fill && p_cons && err == nil);

        MTLResourceOptions opts = MTLResourceStorageModeShared | MTLResourceHazardTrackingModeUntracked;
        id<MTLBuffer> ind_buf = [dev newBufferWithLength:64 options:opts];
        id<MTLBuffer> out_buf = [dev newBufferWithLength:64 options:opts];
        id<MTLBuffer> iter_buf = [dev newBufferWithLength:64 options:opts];
        assert(ind_buf && out_buf && iter_buf);

        // 2. Metal 3 split command buffers ordered by MTLSharedEvent (no cross-CB MTLFence).
        {
            id<MTLCommandQueue> q = [dev newCommandQueue];
            id<MTLSharedEvent> ev = [dev newSharedEvent];
            assert(q && ev);
            uint64_t seq = 0;
            for (uint32_t iter = 1; iter <= 32; iter++) {
                memset(ind_buf.contents, 0, 64);
                memset(out_buf.contents, 0, 64);
                *(uint32_t *)iter_buf.contents = iter;

                id<MTLCommandBuffer> cb1 = [q commandBuffer];
                id<MTLComputeCommandEncoder> c1 = [cb1 computeCommandEncoder];
                [c1 setComputePipelineState:p_fill];
                [c1 setBuffer:ind_buf offset:0 atIndex:0];
                [c1 setBuffer:iter_buf offset:0 atIndex:1];
                [c1 dispatchThreadgroups:MTLSizeMake(1, 1, 1) threadsPerThreadgroup:MTLSizeMake(1, 1, 1)];
                [c1 endEncoding];
                uint64_t v = ++seq;
                [cb1 encodeSignalEvent:ev value:v];
                [cb1 commit];

                id<MTLCommandBuffer> cb2 = [q commandBuffer];
                [cb2 encodeWaitForEvent:ev value:v];
                id<MTLComputeCommandEncoder> c2 = [cb2 computeCommandEncoder];
                [c2 setComputePipelineState:p_cons];
                [c2 setBuffer:ind_buf offset:0 atIndex:0];
                [c2 setBuffer:out_buf offset:0 atIndex:1];
                [c2 dispatchThreadgroupsWithIndirectBuffer:ind_buf
                                      indirectBufferOffset:0
                                     threadsPerThreadgroup:MTLSizeMake(1, 1, 1)];
                [c2 endEncoding];
                [cb2 commit];
                [cb2 waitUntilCompleted];
                assert(cb1.status == MTLCommandBufferStatusCompleted);
                assert(cb2.status == MTLCommandBufferStatusCompleted);

                const uint32_t *out = (const uint32_t *)out_buf.contents;
                for (uint32_t g = 0; g < 4; g++) {
                    assert(out[g] == ((0x5A000000u | iter) + g));
                }
            }
        }

        // 3. Metal 4 consecutive commits on MTL4CommandQueue ordered by signalEvent/waitForEvent.
        if (@available(macOS 26.0, *)) {
            id<MTL4CommandQueue> q4 = [dev newMTL4CommandQueue];
            id<MTL4CommandAllocator> a1 = [dev newCommandAllocator];
            id<MTL4CommandAllocator> a2 = [dev newCommandAllocator];
            id<MTL4CommandBuffer> cb1 = [dev newCommandBuffer];
            id<MTL4CommandBuffer> cb2 = [dev newCommandBuffer];
            MTL4ArgumentTableDescriptor *atd = [MTL4ArgumentTableDescriptor new];
            atd.maxBufferBindCount = 4;
            id<MTL4ArgumentTable> at = [dev newArgumentTableWithDescriptor:atd error:&err];
            id<MTLSharedEvent> ev = [dev newSharedEvent];
            assert(q4 && a1 && a2 && cb1 && cb2 && at && ev && err == nil);

            MTLResidencySetDescriptor *rsd = [MTLResidencySetDescriptor new];
            id<MTLResidencySet> rs = [dev newResidencySetWithDescriptor:rsd error:&err];
            assert(rs && err == nil);
            [rs addAllocation:ind_buf];
            [rs addAllocation:out_buf];
            [rs addAllocation:iter_buf];
            [rs commit];
            [q4 addResidencySet:rs];

            uint64_t seq = 0;
            for (uint32_t iter = 1; iter <= 32; iter++) {
                memset(ind_buf.contents, 0, 64);
                memset(out_buf.contents, 0, 64);
                *(uint32_t *)iter_buf.contents = iter;

                [a1 reset];
                [cb1 beginCommandBufferWithAllocator:a1];
                id<MTL4ComputeCommandEncoder> c1 = [cb1 computeCommandEncoder];
                [c1 setComputePipelineState:p_fill];
                [at setAddress:ind_buf.gpuAddress atIndex:0];
                [at setAddress:iter_buf.gpuAddress atIndex:1];
                [c1 setArgumentTable:at];
                [c1 dispatchThreadgroups:MTLSizeMake(1, 1, 1) threadsPerThreadgroup:MTLSizeMake(1, 1, 1)];
                [c1 endEncoding];
                [cb1 endCommandBuffer];

                [a2 reset];
                [cb2 beginCommandBufferWithAllocator:a2];
                id<MTL4ComputeCommandEncoder> c2 = [cb2 computeCommandEncoder];
                [c2 setComputePipelineState:p_cons];
                [at setAddress:ind_buf.gpuAddress atIndex:0];
                [at setAddress:out_buf.gpuAddress atIndex:1];
                [c2 setArgumentTable:at];
                [c2 dispatchThreadgroupsWithIndirectBuffer:ind_buf.gpuAddress
                                     threadsPerThreadgroup:MTLSizeMake(1, 1, 1)];
                [c2 endEncoding];
                [cb2 endCommandBuffer];

                uint64_t v = ++seq;
                uint64_t done_v = ++seq;
                [q4 commit:&cb1 count:1];
                [q4 signalEvent:ev value:v];
                [q4 waitForEvent:ev value:v];
                [q4 commit:&cb2 count:1];
                [q4 signalEvent:ev value:done_v];
                BOOL ok = [ev waitUntilSignaledValue:done_v timeoutMS:5000];
                assert(ok);

                const uint32_t *out = (const uint32_t *)out_buf.contents;
                for (uint32_t g = 0; g < 4; g++) {
                    assert(out[g] == ((0x5A000000u | iter) + g));
                }
            }
        }
    }
    return 0;
}
BODY
} > "$tmp/check.m"

clang -fobjc-arc -Wall -Wextra -Werror -framework Foundation -framework Metal \
    "$tmp/check.m" -o "$tmp/check"
"$tmp/check"
echo "drain-gpu-shared: ok"
