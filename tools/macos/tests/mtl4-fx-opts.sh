#!/bin/sh
# Live macOS 26+/27+ host test for opt-in MTL4FXFrameInterpolator scaler linking
# (WINMAC_METALFX_FG_LINK_SCALER=1) and macOS 27 internal prev-color management
# (WINMAC_METALFX_FG_INTERNAL_PREV=1).
set -eu

TMP="$(mktemp -d "${TMPDIR:-/tmp}/winmac-mtl4-fx-opts.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT

cat > "$TMP/test.m" <<'OBJC'
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <MetalFX/MetalFX.h>
#include <assert.h>
#include <stdio.h>
#include <unistd.h>

int main(void) {
    @autoreleasepool {
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        assert(dev != nil);
        if (@available(macOS 26.0, *)) {
            if (![dev supportsFamily:(MTLGPUFamily)5002]
                || ![MTLFXTemporalScalerDescriptor supportsMetal4FX:dev]
                || ![MTLFXFrameInterpolatorDescriptor supportsMetal4FX:dev]) {
                printf("mtl4-fx-opts: SKIP (MetalFX 4 unavailable)\n");
                return 0;
            }
            NSError *err = nil;
            MTL4CompilerDescriptor *cd = [MTL4CompilerDescriptor new];
            id<MTL4Compiler> comp = [dev newCompilerWithDescriptor:cd error:&err];
            assert(comp != nil);

            MTLTextureDescriptor *cdesc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA16Float width:320 height:180 mipmapped:NO];
            cdesc.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget | MTLTextureUsageShaderWrite;
            cdesc.storageMode = MTLStorageModePrivate;
            id<MTLTexture> c_in = [dev newTextureWithDescriptor:cdesc];

            MTLTextureDescriptor *ddesc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatR32Float width:320 height:180 mipmapped:NO];
            ddesc.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
            ddesc.storageMode = MTLStorageModePrivate;
            id<MTLTexture> d_in = [dev newTextureWithDescriptor:ddesc];

            MTLTextureDescriptor *mdesc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRG16Float width:320 height:180 mipmapped:NO];
            mdesc.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
            mdesc.storageMode = MTLStorageModePrivate;
            id<MTLTexture> m_in = [dev newTextureWithDescriptor:mdesc];

            MTLTextureDescriptor *odesc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA16Float width:640 height:360 mipmapped:NO];
            odesc.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite | MTLTextureUsageRenderTarget;
            odesc.storageMode = MTLStorageModePrivate;
            id<MTLTexture> c_up = [dev newTextureWithDescriptor:odesc];
            id<MTLTexture> c_fg = [dev newTextureWithDescriptor:odesc];

            MTLFXTemporalScalerDescriptor *tsd = [MTLFXTemporalScalerDescriptor new];
            tsd.colorTextureFormat = MTLPixelFormatRGBA16Float;
            tsd.depthTextureFormat = MTLPixelFormatR32Float;
            tsd.motionTextureFormat = MTLPixelFormatRG16Float;
            tsd.outputTextureFormat = MTLPixelFormatRGBA16Float;
            tsd.inputWidth = 320; tsd.inputHeight = 180;
            tsd.outputWidth = 640; tsd.outputHeight = 360;
            id<MTL4FXTemporalScaler> ts4 = [tsd newTemporalScalerWithDevice:dev compiler:comp];
            assert(ts4 != nil);

            MTLFXFrameInterpolatorDescriptor *fid = [MTLFXFrameInterpolatorDescriptor new];
            fid.colorTextureFormat = MTLPixelFormatRGBA16Float;
            fid.outputTextureFormat = MTLPixelFormatRGBA16Float;
            fid.depthTextureFormat = MTLPixelFormatR32Float;
            fid.motionTextureFormat = MTLPixelFormatRG16Float;
            fid.inputWidth = 320; fid.inputHeight = 180;
            fid.outputWidth = 640; fid.outputHeight = 360;
            fid.scaler = ts4;
            int has_int_prev = 0;
            if (@available(macOS 27.0, *)) {
                if ([fid respondsToSelector:@selector(setRequiresPrevColorTexture:)]) {
                    fid.requiresPrevColorTexture = NO;
                    has_int_prev = 1;
                }
            }
            id<MTL4FXFrameInterpolator> fi4 = [fid newFrameInterpolatorWithDevice:dev compiler:comp];
            assert(fi4 != nil);

            id<MTL4CommandQueue> q4 = [dev newMTL4CommandQueue];
            id<MTL4CommandAllocator> alloc = [dev newCommandAllocator];
            id<MTL4CommandBuffer> cb4 = [dev newCommandBuffer];
            MTLResidencySetDescriptor *rsd = [MTLResidencySetDescriptor new];
            rsd.initialCapacity = 8;
            id<MTLResidencySet> rs = [dev newResidencySetWithDescriptor:rsd error:&err];
            id<MTLAllocation> allocs[5] = { c_in, d_in, m_in, c_up, c_fg };
            [rs addAllocations:allocs count:5];
            [rs commit];
            [q4 addResidencySet:rs];

            id<MTLSharedEvent> ev = [dev newSharedEvent];
            for (uint64_t f = 1; f <= 2; f++) {
                [alloc reset];
                [cb4 beginCommandBufferWithAllocator:alloc];
                ts4.colorTexture = c_in; ts4.depthTexture = d_in; ts4.motionTexture = m_in; ts4.outputTexture = c_up;
                ts4.reset = (f == 1);
                [ts4 encodeToCommandBuffer:cb4];
                fi4.colorTexture = c_up;
                fi4.prevColorTexture = has_int_prev ? nil : c_up;
                fi4.depthTexture = d_in; fi4.motionTexture = m_in; fi4.outputTexture = c_fg;
                fi4.shouldResetHistory = (f == 1);
                fi4.deltaTime = 1.0f / 60.0f;
                fi4.nearPlane = 0.1f; fi4.farPlane = 1000.0f; fi4.fieldOfView = 60.0f; fi4.aspectRatio = 16.0f / 9.0f;
                [fi4 encodeToCommandBuffer:cb4];
                [cb4 endCommandBuffer];
                [q4 commit:&cb4 count:1];
                [q4 signalEvent:ev value:f];
                while (ev.signaledValue < f) usleep(100);
            }
            printf("mtl4-fx-opts: PASS (scaler_linked=1, internal_prev=%d, 2 frames encoded)\n", has_int_prev);
            return 0;
        }
        printf("mtl4-fx-opts: SKIP (macOS < 26)\n");
        return 0;
    }
}
OBJC

/usr/bin/clang -arch arm64 -mmacosx-version-min=26.0 -O2 -fobjc-arc -Wall \
    -x objective-c "$TMP/test.m" -framework Foundation -framework Metal -framework MetalFX -o "$TMP/test"
MTL_DEBUG_LAYER=1 "$TMP/test"
