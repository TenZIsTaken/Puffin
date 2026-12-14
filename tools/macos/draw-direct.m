// SPDX-License-Identifier: GPL-3.0-or-later
// Native offscreen draw-call control. Build with -fobjc-arc -framework Metal -framework Foundation.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

enum { WIDTH = 1280, HEIGHT = 720, SIDE = 80, DRAWS = SIDE * SIDE, IN_FLIGHT = 3 };

static NSString *const shader =
    @"#include <metal_stdlib>\n"
     "using namespace metal;\n"
     "struct Out { float4 position [[position]]; float4 color; };\n"
     "constant uint2 corners[6] = {uint2(0,0), uint2(1,0), uint2(0,1),\n"
     "                            uint2(0,1), uint2(1,0), uint2(1,1)};\n"
     "vertex Out drawVS(uint index [[vertex_id]], device const uint *ids [[buffer(0)]]) {\n"
     "    uint id = ids[index];\n"
     "    uint tile = id / 6;\n"
     "    uint2 cell = uint2(tile % 80, tile / 80);\n"
     "    float2 p = float2(cell + corners[id % 6]) / 80.0f;\n"
     "    Out out;\n"
     "    out.position = float4(2*p.x - 1, 1 - 2*p.y, 0, 1);\n"
     "    out.color = float4(float(cell.x % 2), float(cell.y % 2), 1, 1);\n"
     "    return out;\n"
     "}\n"
     "fragment float4 drawPS(Out in [[stage_in]]) { return in.color; }\n";

static void requireDraw(BOOL ok, const char *step, NSError *error) {
    if (!ok) {
        fprintf(stderr, "Metal draw failed at %s%s%s\n", step, error ? ": " : "",
                error ? error.description.UTF8String : "");
        exit(1);
    }
}

static void check(id<MTLCommandBuffer> cb) {
    requireDraw(cb.status == MTLCommandBufferStatusCompleted, "GPU execution", cb.error);
}

static id<MTLCommandBuffer> encode(id<MTLCommandQueue> queue, MTLRenderPassDescriptor *pass,
                                   id<MTLRenderPipelineState> pipeline, id<MTLBuffer> ids, int tilesPerDraw) {
    id<MTLCommandBuffer> cb = [queue commandBuffer];
    id<MTLRenderCommandEncoder> enc = [cb renderCommandEncoderWithDescriptor:pass];
    requireDraw(enc != nil, "render encoder creation", nil);
    [enc setRenderPipelineState:pipeline];
    [enc setVertexBuffer:ids offset:0 atIndex:0];
    [enc setCullMode:MTLCullModeNone];
    for (NSUInteger tile = 0; tile < DRAWS; tile += tilesPerDraw)
        [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:tile * 6 vertexCount:6 * tilesPerDraw];
    [enc endEncoding];
    return cb;
}

// One command buffer per frame. Drain the single queue at each batch boundary.
// Both times are means per frame. Wall includes the wait for GPU completion.
static void measure(id<MTLCommandQueue> queue, MTLRenderPassDescriptor *pass,
                    id<MTLRenderPipelineState> pipeline, id<MTLBuffer> ids,
                    const char *phase, int frames, int batch, int tilesPerDraw) {
    uint64_t wall = 0, enqueue = 0;
    for (int base = 0; base < frames; base += batch) {
        @autoreleasepool {
            id<MTLCommandBuffer> work[IN_FLIGHT];
            int n = MIN(frames - base, batch);
            uint64_t start = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
            for (int i = 0; i < n; ++i) {
                work[i] = encode(queue, pass, pipeline, ids, tilesPerDraw);
                [work[i] commit];
            }
            enqueue += clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - start;
            [work[n - 1] waitUntilCompleted];
            wall += clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - start;
            for (int i = 0; i < n; ++i) check(work[i]);
        }
    }
    printf("DRAW phase=%s frames=%d batch=%d draws=%d wall_ms=%.4f enqueue_ms=%.4f\n",
           phase, frames, batch, DRAWS / tilesPerDraw, wall / 1e6 / frames, enqueue / 1e6 / frames);
}

// Read the last measured frame after the queue has drained. No additional
// rendering or readback work is included in either timing.
static BOOL validate(id<MTLCommandQueue> queue, id<MTLTexture> target) {
    const NSUInteger stride = WIDTH * 4;
    id<MTLBuffer> data = [queue.device newBufferWithLength:stride * HEIGHT options:MTLResourceStorageModeShared];
    id<MTLCommandBuffer> cb = [queue commandBuffer];
    id<MTLBlitCommandEncoder> blit = [cb blitCommandEncoder];
    requireDraw(data && blit, "readback allocation", nil);
    [blit copyFromTexture:target sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0, 0, 0)
               sourceSize:MTLSizeMake(WIDTH, HEIGHT, 1) toBuffer:data destinationOffset:0
   destinationBytesPerRow:stride destinationBytesPerImage:stride * HEIGHT];
    [blit endEncoding];
    [cb commit];
    [cb waitUntilCompleted];
    check(cb);
    int matches = 0;
    const int w = WIDTH / SIDE, h = HEIGHT / SIDE;
    for (int y = 0; y < SIDE; ++y) {
        for (int x = 0; x < SIDE; ++x) {
            const uint8_t *p = (const uint8_t *)data.contents + (y * h + h / 2) * stride + (x * w + w / 2) * 4;
            if (p[0] == 255 * (x % 2) && p[1] == 255 * (y % 2) && p[2] == 255 && p[3] == 255)
                ++matches;
        }
    }
    printf("DRAW_RESULT centers=%d/%d\n", matches, DRAWS);
    return matches == DRAWS;
}

int main(void) {
    @autoreleasepool {
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        id<MTLCommandQueue> queue = [device newCommandQueue];
        requireDraw(queue != nil, "device or queue creation", nil);
        NSError *error = nil;
        id<MTLLibrary> library = [device newLibraryWithSource:shader options:nil error:&error];
        requireDraw(library != nil, "shader compilation", error);
        MTLRenderPipelineDescriptor *desc = [MTLRenderPipelineDescriptor new];
        desc.vertexFunction = [library newFunctionWithName:@"drawVS"];
        desc.fragmentFunction = [library newFunctionWithName:@"drawPS"];
        desc.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA8Unorm;
        desc.colorAttachments[0].blendingEnabled = NO;
        id<MTLRenderPipelineState> pipeline = [device newRenderPipelineStateWithDescriptor:desc error:&error];
        requireDraw(pipeline != nil, "pipeline creation", error);
        // Match the translated probe's single uint vertex attribute. The
        // buffer is filled once, before warmup, and reused by all 6,400 draws.
        id<MTLBuffer> ids = [device newBufferWithLength:DRAWS * 6 * sizeof(uint32_t)
                                                options:MTLResourceStorageModeShared];
        requireDraw(ids != nil, "vertex buffer creation", nil);
        uint32_t *values = ids.contents;
        for (uint32_t i = 0; i < DRAWS * 6; ++i) values[i] = i;
        MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA8Unorm
                                                                                     width:WIDTH height:HEIGHT mipmapped:NO];
        td.storageMode = MTLStorageModePrivate;
        td.usage = MTLTextureUsageRenderTarget;
        id<MTLTexture> target = [device newTextureWithDescriptor:td];
        requireDraw(target != nil, "render target creation", nil);
        MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture = target;
        pass.colorAttachments[0].loadAction = MTLLoadActionClear;
        pass.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 0, 1);
        pass.colorAttachments[0].storeAction = MTLStoreActionStore;
        measure(queue, pass, pipeline, ids, "warmup", 10, 1, 1);
        measure(queue, pass, pipeline, ids, "serial", 60, 1, 1);
        measure(queue, pass, pipeline, ids, "batched", 60, IN_FLIGHT, 1);
        if (!validate(queue, target)) return 2;
        // Same vertices and target in one draw to isolate submission cost.
        measure(queue, pass, pipeline, ids, "merged", 60, IN_FLIGHT, DRAWS);
        return validate(queue, target) ? 0 : 2;
    }
}
