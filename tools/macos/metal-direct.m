// SPDX-License-Identifier: GPL-3.0-or-later
// Offscreen native control for the D3D12 MetalFX moving-edge diagnostic.
// clang -O2 -fobjc-arc -mmacosx-version-min=26.0 -framework Foundation -framework Metal -framework MetalFX tools/macos/metal-direct.m -o target/macos/metal-direct
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <MetalFX/MetalFX.h>
#import <simd/simd.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

enum { W = 1280, H = 720, OUT_W = 1920, OUT_H = 1080, POSITIONS = 7, SEED_FRAMES = 3, PERIOD = 2 * (POSITIONS - 1), MAX_BATCH = 64 };
typedef id<MTLTexture> Texture;
typedef id<MTLCommandBuffer> Commands;

static void require(BOOL ok, const char *message) {
    if (!ok) {
        fprintf(stderr, "MetalFX probe failed: %s\n", message);
        exit(1);
    }
}

static void check(Commands cb) {
    if (cb.status != MTLCommandBufferStatusCompleted) {
        fprintf(stderr, "Metal command buffer status %lu: %s\n", (unsigned long)cb.status,
                cb.error ? cb.error.description.UTF8String : "no error description");
        exit(1);
    }
}

static Texture texture(id<MTLDevice> dev, int w, int h, MTLPixelFormat format, MTLTextureUsage usage) {
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format
                                                                            width:w height:h mipmapped:NO];
    d.usage = usage | MTLTextureUsageRenderTarget;
    d.storageMode = MTLStorageModePrivate;
    Texture t = [dev newTextureWithDescriptor:d];
    require(t != nil, "private texture allocation");
    return t;
}

static void clear(Commands cb, Texture t, MTLClearColor value) {
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    pass.colorAttachments[0].texture = t;
    pass.colorAttachments[0].loadAction = MTLLoadActionClear;
    pass.colorAttachments[0].storeAction = MTLStoreActionStore;
    pass.colorAttachments[0].clearColor = value;
    id<MTLRenderCommandEncoder> encoder = [cb renderCommandEncoderWithDescriptor:pass];
    require(encoder != nil, "clear encoder");
    [encoder endEncoding];
}

// Build all immutable inputs once. Each successive image translates by 16
// render pixels (24 output pixels). Neither clears nor blits enter the timings.
static Texture edge(Commands cb, Texture green, int x) {
    Texture t = texture(cb.device, (int)green.width, (int)green.height, green.pixelFormat, green.usage);
    clear(cb, t, MTLClearColorMake(0.75, 0.10, 0.05, 1));
    id<MTLBlitCommandEncoder> blit = [cb blitCommandEncoder];
    require(blit != nil, "edge encoder");
    [blit copyFromTexture:green sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0, 0, 0)
               sourceSize:MTLSizeMake(t.width - x, t.height, 1)
                toTexture:t destinationSlice:0 destinationLevel:0 destinationOrigin:MTLOriginMake(x, 0, 0)];
    [blit endEncoding];
    return t;
}

@interface Probe : NSObject {
    Texture color[POSITIONS], real[POSITIONS], motion[2];
    id<MTLFXTemporalScaler> sr;
    id<MTLFXFrameInterpolator> fg;
}
@property(nonatomic, readonly) id<MTLCommandQueue> queue;
@property(nonatomic, readonly) const char *mode;
- (instancetype)initWithDevice:(id<MTLDevice>)dev combined:(BOOL)combined;
- (void)encode:(Commands)cb position:(int)pos direction:(int)dir reset:(BOOL)reset;
- (BOOL)validate;
@end

@implementation Probe
- (instancetype)initWithDevice:(id<MTLDevice>)dev combined:(BOOL)combined {
    if (!(self = [super init])) return nil;
    _mode = combined ? "combined" : "upscale";
    _queue = [dev newCommandQueue];
    require(_queue != nil, "command queue creation");
    MTLFXTemporalScalerDescriptor *sd = [MTLFXTemporalScalerDescriptor new];
    sd.inputWidth = W;
    sd.inputHeight = H;
    sd.outputWidth = OUT_W;
    sd.outputHeight = OUT_H;
    sd.colorTextureFormat = MTLPixelFormatRGBA16Float;
    sd.outputTextureFormat = sd.colorTextureFormat;
    sd.motionTextureFormat = MTLPixelFormatRG16Float;
    sd.depthTextureFormat = MTLPixelFormatR32Float;
    sd.autoExposureEnabled = NO;
    sd.requiresSynchronousInitialization = YES;
    sr = [sd newTemporalScalerWithDevice:dev];
    require(sr != nil, "temporal scaler creation");
    sr.inputContentWidth = W;
    sr.inputContentHeight = H;
    sr.preExposure = 1;
    sr.depthReversed = YES;
    sr.jitterOffsetX = sr.jitterOffsetY = 0;
    sr.motionVectorScaleX = sr.motionVectorScaleY = 1;
    sr.outputTexture = texture(dev, OUT_W, OUT_H, sd.outputTextureFormat, sr.outputTextureUsage);
    if (combined) {
        require([MTLFXFrameInterpolatorDescriptor supportsDevice:dev], "unsupported interpolator");
        MTLFXFrameInterpolatorDescriptor *fd = [MTLFXFrameInterpolatorDescriptor new];
        fd.inputWidth = W;
        fd.inputHeight = H;
        fd.outputWidth = OUT_W;
        fd.outputHeight = OUT_H;
        fd.colorTextureFormat = MTLPixelFormatRGBA8Unorm;
        fd.outputTextureFormat = fd.colorTextureFormat;
        fd.motionTextureFormat = sd.motionTextureFormat;
        fd.depthTextureFormat = sd.depthTextureFormat;
        fg = [fd newFrameInterpolatorWithDevice:dev];
        require(fg != nil, "frame interpolator creation");
        fg.depthReversed = YES;
        fg.motionVectorScaleX = fg.motionVectorScaleY = 1;
        fg.jitterOffsetX = fg.jitterOffsetY = 0;
        fg.deltaTime = 1.f / 30;
        fg.nearPlane = .1f;
        fg.farPlane = 1000;
        fg.fieldOfView = 57.29578f; // one radian
        fg.aspectRatio = (float)OUT_W / OUT_H;
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 270000
        if (@available(macOS 27.0, *)) {
            fg.contentWidth = W;
            fg.contentHeight = H;
            fg.worldToViewMatrix = matrix_identity_float4x4;
            fg.viewToClipMatrix = matrix_identity_float4x4;
        }
#endif
        fg.outputTexture = texture(dev, OUT_W, OUT_H, fd.outputTextureFormat, fg.outputTextureUsage);
    }
    @autoreleasepool {
        Commands cb = [_queue commandBuffer];
        Texture depth = texture(dev, W, H, sd.depthTextureFormat, sr.depthTextureUsage | fg.depthTextureUsage);
        clear(cb, depth, MTLClearColorMake(.5, 0, 0, 0));
        sr.depthTexture = depth;
        fg.depthTexture = depth;
        for (int i = 0; i < 2; ++i) {
            motion[i] = texture(dev, W, H, sd.motionTextureFormat, sr.motionTextureUsage | fg.motionTextureUsage);
            clear(cb, motion[i], MTLClearColorMake(i ? -16 : 16, 0, 0, 0));
        }
        MTLClearColor green = MTLClearColorMake(.05, .80, .05, 1);
        Texture low = texture(dev, W, H, sd.colorTextureFormat, sr.colorTextureUsage);
        clear(cb, low, green);
        Texture high = nil;
        if (fg) {
            high = texture(dev, OUT_W, OUT_H, fg.colorTextureFormat, fg.colorTextureUsage);
            clear(cb, high, green);
        }
        for (int i = 0; i < POSITIONS; ++i) {
            color[i] = edge(cb, low, 320 + 16 * i);
            if (fg) real[i] = edge(cb, high, 480 + 24 * i);
        }
        [cb commit];
        [cb waitUntilCompleted];
        check(cb);
    }
    return self;
}

- (void)encode:(Commands)cb position:(int)pos direction:(int)dir reset:(BOOL)reset {
    sr.colorTexture = color[pos];
    sr.motionTexture = motion[dir > 0];
    sr.reset = reset;
    [sr encodeToCommandBuffer:cb];
    if (fg) {
        // Like the D3D12 test, feed FG independent final-color textures.
        // This excludes tone mapping and avoids testing SR artifacts twice.
        fg.prevColorTexture = real[reset ? pos : pos - dir];
        fg.colorTexture = real[pos];
        fg.motionTexture = motion[dir > 0];
        fg.shouldResetHistory = reset;
        [fg encodeToCommandBuffer:cb];
    }
}

static void readRow(id<MTLBlitCommandEncoder> blit, Texture t, id<MTLBuffer> result,
                    NSUInteger offset, NSUInteger stride) {
    [blit copyFromTexture:t sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0, OUT_H / 2, 0)
               sourceSize:MTLSizeMake(OUT_W, 1, 1) toBuffer:result destinationOffset:offset
   destinationBytesPerRow:stride destinationBytesPerImage:stride];
}

static BOOL checkEdge(const void *pixels, BOOL generated, int expected) {
    const uint8_t *bytes = pixels;
    const __fp16 *half = pixels;
    int first = -1, red = 0, green = 0;
    for (int x = 0; x < OUT_W; ++x) {
        float r = generated ? bytes[4 * x] / 255.f : half[4 * x];
        float g = generated ? bytes[4 * x + 1] / 255.f : half[4 * x + 1];
        float threshold = generated ? 61.f / 255 : .25f;
        if (g > r && g >= threshold && isfinite(g)) {
            if (first == -1) first = x;
            ++green;
        } else if (r > g && r >= threshold && isfinite(r)) ++red;
    }
    printf(" %s=%d(red=%d,green=%d)", generated ? "FG" : "SR", first, red, green);
    return first == expected && red == expected && green == OUT_W - expected;
}

- (BOOL)validate {
    id<MTLBuffer> row = [_queue.device newBufferWithLength:OUT_W * 12 options:MTLResourceStorageModeShared];
    require(row != nil, "readback allocation");
    int scales = 0, midpoints = 0;
    for (int dir = 1; dir >= -1; dir -= 2) {
        for (int i = 0; i < POSITIONS; ++i) {
            int pos = dir > 0 ? i : POSITIONS - i - 1;
            Commands cb = [_queue commandBuffer];
            MTLClearColor blue = MTLClearColorMake(0, 0, 1, 1);
            clear(cb, sr.outputTexture, blue);
            if (fg) clear(cb, fg.outputTexture, blue);
            [self encode:cb position:pos direction:dir reset:i == 0];
            id<MTLBlitCommandEncoder> blit = [cb blitCommandEncoder];
            require(blit != nil, "readback encoder");
            readRow(blit, sr.outputTexture, row, 0, OUT_W * 8);
            if (fg) readRow(blit, fg.outputTexture, row, OUT_W * 8, OUT_W * 4);
            [blit endEncoding];
            [cb commit];
            [cb waitUntilCompleted];
            check(cb);
            int current = 480 + pos * 24;
            printf("PIXELS mode=%s dir=%d frame=%d real=%d", _mode, dir, i, current);
            scales += checkEdge(row.contents, NO, current);
            if (fg) {
                BOOL match = checkEdge((const uint8_t *)row.contents + OUT_W * 8, YES, current - dir * 12);
                if (i >= SEED_FRAMES) midpoints += match;
            }
            putchar('\n');
        }
    }
    printf("RESULT mode=%s upscaled=%d/14 midpoints=%d/%d\n", _mode, scales, midpoints, fg ? 8 : 0);
    return scales == 14 && (!fg || midpoints == 8);
}
@end

static double nowMS(void) {
    return clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 1e6;
}

static int compareTime(const void *a, const void *b) {
    double diff = *(const double *)a - *(const double *)b;
    return (diff > 0) - (diff < 0);
}

// One command buffer per input frame. In batch mode the CPU submits up to
// 'batch' frames, then drains this single queue once. Command buffer timestamps
// can overlap, so their mean is not a throughput measurement. Wall percentiles
// are per-block times divided by the number of input frames in that block.
static void measure(Probe *probe, const char *phase, int start, int count, int batch, BOOL samples) {
    double *gpu = calloc(count, sizeof(double));
    double *block = calloc(count, sizeof(double));
    require(gpu && block, "measurement storage");
    int blocks = 0;
    double enqueue = 0, wait = 0, totalGPU = 0;
    for (int base = 0; base < count; base += batch) {
        @autoreleasepool {
            int n = MIN(batch, count - base);
            Commands work[MAX_BATCH];
            double t0 = nowMS();
            for (int i = 0; i < n; ++i) {
                int frame = start + base + i;
                int step = frame % PERIOD;
                int pos = step < POSITIONS ? step : PERIOD - step;
                int dir = (step > 0 && step < POSITIONS) || frame == 0 ? 1 : -1;
                work[i] = [probe.queue commandBuffer];
                require(work[i] != nil, "command buffer allocation");
                [probe encode:work[i] position:pos direction:dir reset:frame == 0];
                [work[i] commit];
            }
            double t1 = nowMS();
            [work[n - 1] waitUntilCompleted];
            double t2 = nowMS();
            enqueue += t1 - t0;
            wait += t2 - t1;
            block[blocks++] = (t2 - t0) / n;
            for (int i = 0; i < n; ++i) {
                check(work[i]);
                double ms = (work[i].GPUEndTime - work[i].GPUStartTime) * 1000;
                require(work[i].GPUStartTime > 0 && ms > 0, "unavailable GPU timestamps");
                gpu[base + i] = ms;
                totalGPU += ms;
            }
        }
    }
    if (samples) {
        for (int i = 0; i < count; ++i)
            printf("SAMPLE mode=%s phase=%s frame=%d block_wall_ms_per_frame=%.4f gpu_ms=%.4f\n",
                   probe.mode, phase, i, block[i / batch], gpu[i]);
    }
    qsort(gpu, count, sizeof(double), compareTime);
    qsort(block, blocks, sizeof(double), compareTime);
    printf("TIME mode=%s phase=%s frames=%d batch=%d blocks=%d wall_ms=%.4f enqueue_ms=%.4f "
           "wait_ms=%.4f block_wall_p50_ms=%.4f block_wall_p95_ms=%.4f "
           "gpu_ms=%.4f gpu_p50_ms=%.4f gpu_p95_ms=%.4f\n",
           probe.mode, phase, count, batch, blocks, (enqueue + wait) / count, enqueue / count,
           wait / count, block[(blocks - 1) / 2], block[(95 * blocks - 1) / 100],
           totalGPU / count, gpu[(count - 1) / 2], gpu[(95 * count - 1) / 100]);
    free(gpu);
    free(block);
}

static int usage(const char *program) {
    fprintf(stderr, "usage: %s [--mode both|upscale|combined] [--warmup 20] [--frames 120] "
                    "[--batch 6] [--samples]\n", program);
    return 2;
}

int main(int argc, char **argv) {
    int frames = 120, warmup = 20, batch = 6;
    const char *mode = "both";
    BOOL samples = NO;
    for (int i = 1; i < argc; ++i) {
        const char *key = argv[i];
        if (!strcmp(key, "--samples")) {
            samples = YES;
            continue;
        }
        if (++i == argc) return usage(argv[0]);
        if (!strcmp(key, "--mode")) {
            mode = argv[i];
            if (strcmp(mode, "upscale") && strcmp(mode, "combined") && strcmp(mode, "both"))
                return usage(argv[0]);
            continue;
        }
        char *end;
        long n = strtol(argv[i], &end, 10);
        if (*end || n < 1 || n > 1000000) return usage(argv[0]);
        if (!strcmp(key, "--frames")) frames = (int)n;
        else if (!strcmp(key, "--warmup")) warmup = (int)n;
        else if (!strcmp(key, "--batch") && n <= MAX_BATCH) batch = (int)n;
        else return usage(argv[0]);
    }
    @autoreleasepool {
        setbuf(stdout, NULL);
        id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
        require(dev && [MTLFXTemporalScalerDescriptor supportsDevice:dev], "no temporal scaler");
        printf("DEVICE name=\"%s\" input=1280x720 output=1920x1080 present=off timing=ms_per_input_frame\n",
               dev.name.UTF8String);
        BOOL ok = YES;
        for (int combined = 0; combined <= 1; ++combined) {
            if (!strcmp(mode, combined ? "upscale" : "combined")) continue;
            @autoreleasepool {
                double t0 = nowMS();
                Probe *p = [[Probe alloc] initWithDevice:dev combined:combined];
                printf("SETUP mode=%s setup_ms=%.3f\n", p.mode, nowMS() - t0);
                measure(p, "warmup", 0, warmup, 1, samples);
                measure(p, "serial", warmup, frames, 1, samples);
                measure(p, "batched", warmup + frames, frames, batch, samples);
                if (![p validate]) ok = NO;
            }
        }
        return ok ? 0 : 3;
    }
}
