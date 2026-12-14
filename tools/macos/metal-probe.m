// Adapted from mathiash98/vodka-macos f1fa732 (GPL-3.0). See docs/macos.md.
// Native control for the Wine probe. Exercise a private allocation and a
// GPU-to-CPU copy with Metal's default hazard tracking on the actual device.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <MetalFX/MetalFX.h>
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv) {
    @autoreleasepool {
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        if (!device) {
            fprintf(stderr, "No default Metal device\n");
            return 1;
        }
        if (argc == 2 && !strcmp(argv[1], "--features")) {
            BOOL fg = NO;
            BOOL sr = NO;
            if (@available(macOS 13.0, *)) sr = [MTLFXTemporalScalerDescriptor supportsDevice:device];
            if (@available(macOS 26.0, *)) fg = [MTLFXFrameInterpolatorDescriptor supportsDevice:device];
            printf("%d %d\n", !!sr, !!fg);
            return 0;
        }
        printf("Metal: %s, unified memory: %s, recommended working set: %llu MiB\n",
               device.name.UTF8String, device.hasUnifiedMemory ? "yes" : "no",
               (unsigned long long)(device.recommendedMaxWorkingSetSize >> 20));

        if (@available(macOS 26.0, *)) {
            printf("Ray tracing: %s, MetalFX interpolation: %s\n",
                   device.supportsRaytracing ? "yes" : "no",
                   [MTLFXFrameInterpolatorDescriptor supportsDevice:device] ? "yes" : "no");
        }
        const NSUInteger size = 4096;
        id<MTLBuffer> gpu = [device newBufferWithLength:size options:MTLResourceStorageModePrivate];
        id<MTLBuffer> cpu = [device newBufferWithLength:size options:MTLResourceStorageModeShared];
        id<MTLCommandQueue> queue = [device newCommandQueue];
        id<MTLCommandBuffer> commands = [queue commandBuffer];
        id<MTLBlitCommandEncoder> blit = [commands blitCommandEncoder];
        if (!gpu || !cpu || !blit) {
            fprintf(stderr, "Metal resource or encoder allocation failed\n");
            return 1;
        }
        [blit fillBuffer:gpu range:NSMakeRange(0, size) value:0x5a];
        [blit copyFromBuffer:gpu sourceOffset:0 toBuffer:cpu destinationOffset:0 size:size];
        [blit endEncoding];
        [commands commit];
        [commands waitUntilCompleted];
        if (commands.status != MTLCommandBufferStatusCompleted) {
            fprintf(stderr, "Metal blit failed: %s\n", commands.error.description.UTF8String);
            return 1;
        }
        const uint8_t *bytes = cpu.contents;
        for (NSUInteger i = 0; i < size; ++i) {
            if (bytes[i] != 0x5a) {
                fprintf(stderr, "Metal readback mismatch at byte %lu\n", (unsigned long)i);
                return 1;
            }
        }
        puts("Metal blit and readback passed");
    }
    return 0;
}
