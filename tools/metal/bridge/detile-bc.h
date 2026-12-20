// Native Metal compute-shader BC texture detiling pipeline (PR #312, K_DETILE_BC).
// Extracted from metal-bridge.sh to stay under the 512 KiB asset-policy limit.
static const char *DETILE_BC_SOURCE =
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "struct DetileParams {\n"
    "    uint width, height, row_pitch, bpe;\n"
    "    uint block_w_log2, block_h_log2, blocks_per_row, block_bytes;\n"
    "    uint x0, x1, x2, x3, x4, x5, x6, x7;\n"
    "    uint y0, y1, y2, y3, y4, y5, y6, y7;\n"
    "};\n"
    "kernel void detile_bc(\n"
    "    device const uint *tiled [[buffer(0)]],\n"
    "    device uint *out_bytes [[buffer(1)]],\n"
    "    constant DetileParams &p [[buffer(2)]],\n"
    "    uint2 id [[thread_position_in_grid]])\n"
    "{\n"
    "    uint x = id.x, y = id.y;\n"
    "    if (x >= p.width || y >= p.height) return;\n"
    "    uint src = (((y >> p.block_h_log2) * p.blocks_per_row) + (x >> p.block_w_log2)) * p.block_bytes;\n"
    "    src |= ((x & 1u) ? p.x0 : 0u) | ((x & 2u) ? p.x1 : 0u) | ((x & 4u) ? p.x2 : 0u) | ((x & 8u) ? p.x3 : 0u);\n"
    "    src |= ((x & 16u) ? p.x4 : 0u) | ((x & 32u) ? p.x5 : 0u) | ((x & 64u) ? p.x6 : 0u) | ((x & 128u) ? p.x7 : 0u);\n"
    "    src |= ((y & 1u) ? p.y0 : 0u) | ((y & 2u) ? p.y1 : 0u) | ((y & 4u) ? p.y2 : 0u) | ((y & 8u) ? p.y3 : 0u);\n"
    "    src |= ((y & 16u) ? p.y4 : 0u) | ((y & 32u) ? p.y5 : 0u) | ((y & 64u) ? p.y6 : 0u) | ((y & 128u) ? p.y7 : 0u);\n"
    "    uint s = src >> 2;\n"
    "    uint d = (y * p.row_pitch + x * p.bpe) >> 2;\n"
    "    out_bytes[d] = tiled[s];\n"
    "    out_bytes[d + 1] = tiled[s + 1];\n"
    "    if (p.bpe == 16u) {\n"
    "        out_bytes[d + 2] = tiled[s + 2];\n"
    "        out_bytes[d + 3] = tiled[s + 3];\n"
    "    }\n"
    "}\n";

static id<MTLComputePipelineState> detile_bc_pipeline(void)
{
    static id<MTLComputePipelineState> made;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        NSError *e = nil;
        id<MTLLibrary> l = [device newLibraryWithSource:[NSString stringWithUTF8String:DETILE_BC_SOURCE] options:nil error:&e];
        id<MTLFunction> f = [l newFunctionWithName:@"detile_bc"];
        made = f ? [device newComputePipelineStateWithFunction:f error:&e] : nil;
        if (!made) fprintf(stderr, "winmac_metal: detile_bc pipeline failed: %s\n", e.localizedDescription.UTF8String ?: "?");
    });
    return made;
}
