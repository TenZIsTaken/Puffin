// SPDX-License-Identifier: GPL-3.0-or-later
// Offscreen D3D12 counterpart of metal-direct.m. Uses the NGX parameter ABI in
// dlss.rs and inputs adapted from mathiash98/vodka-macos f1fa732
// (crates/larp-gpu/src/dlssfg/metalfx.rs, derived from zzoko/larp-macos).
// Build: x86_64-w64-mingw32-clang -O2 metalfx-probe.c -o metalfx-probe.exe -ld3d12 -ldxgi
// Run with the GPTK bridge in the test prefix. No game data or swap chain.

#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <d3d12.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { W = 1280, H = 720, OUT_W = 1920, OUT_H = 1080, POSITIONS = 7, SEED_FRAMES = 3, PERIOD = 2 * (POSITIONS - 1), MAX_BATCH = 64 };
enum {
    DEPTH,
    LEFT_MOTION,
    RIGHT_MOTION,
    COLOR,
    REAL = COLOR + POSITIONS,
    SCALED = REAL + POSITIONS,
    GENERATED,
    TEXTURES
};
enum { UPSCALE, INTERPOLATE, FEATURES };

static void require(int ok, const char *message) {
    if (!ok) {
        fprintf(stderr, "MetalFX probe failed: %s\n", message);
        exit(1);
    }
}

#define CHECK(call)                                                                                          \
    do {                                                                                                     \
        unsigned status = (call);                                                                            \
        if (status & 0x80000000u) {                                                                          \
            fprintf(stderr, "%s failed (%#x)\n", #call, status);                                             \
            exit(1);                                                                                         \
        }                                                                                                    \
    } while (0)

static double now_ms(void) {
    static LARGE_INTEGER frequency;
    LARGE_INTEGER counter;
    if (!frequency.QuadPart)
        require(QueryPerformanceFrequency(&frequency), "timer frequency");
    require(QueryPerformanceCounter(&counter), "performance counter");
    return 1000.0 * counter.QuadPart / frequency.QuadPart;
}

typedef struct {
    void **v;
} Params;
typedef struct {
    void *paths;
    unsigned n;
    void *opaque, *callback;
    unsigned log;
    unsigned char sinks;
} Info;
typedef unsigned (*Init)(const char *, int, const char *, const wchar_t *, ID3D12Device *, unsigned,
                         const Info *);
typedef unsigned (*GetMap)(Params **);
typedef unsigned (*FreeMap)(Params *);
typedef unsigned (*Make)(ID3D12GraphicsCommandList *, int, Params *, void **);
typedef unsigned (*FreeF)(void *);
typedef unsigned (*Finish)(ID3D12Device *);
typedef unsigned (*Get)(Params *, const char *, void *);
typedef void (*Set)(Params *, const char *, unsigned);
typedef void (*SetF)(Params *, const char *, float);
typedef unsigned (*Eval)(ID3D12GraphicsCommandList *, void *, Params *, void *);
typedef void (*SetPtr)(Params *, const char *, void *);

static struct {
    GetMap allocate;
    FreeMap destroy;
    Make create;
    FreeF release;
    Eval evaluate;
    Finish shutdown;
    int reversed;
    int supports_fg;
} ngx;

#define API(field, type, name)                                                                               \
    do {                                                                                                     \
        field = (type)GetProcAddress(mod, "NVSDK_NGX_D3D12_" #name);                                         \
        require(field != NULL, "missing NGX " #name);                                                        \
    } while (0)

// Two parameter layouts reverse each family of overloads. Select once at startup.
#define SU(k, y) ((Set)p->v[ngx.reversed ? 4 : 3])(p, k, y)
#define SI(k, y) ((Set)p->v[ngx.reversed ? 3 : 4])(p, k, y)
#define SF(k, y) ((SetF)p->v[ngx.reversed ? 6 : 1])(p, k, y)
#define SR(k, y) ((SetPtr)p->v[ngx.reversed ? 1 : 6])(p, k, y)
#define SP(k, y) ((SetPtr)p->v[ngx.reversed ? 0 : 7])(p, k, y)

static Params *parameters(void) {
    Params *params = NULL;
    CHECK(ngx.allocate(&params));
    require(params != NULL, "parameter allocation");
    return params;
}

static void start_ngx(ID3D12Device *device) {
    HMODULE mod = LoadLibraryW(L"nvngx.dll");
    require(mod != NULL, "nvngx.dll unavailable");
    Init init;
    GetMap capabilities;
    API(init, Init, Init_ProjectID);
    API(capabilities, GetMap, GetCapabilityParameters);
    API(ngx.allocate, GetMap, AllocateParameters);
    API(ngx.destroy, FreeMap, DestroyParameters);
    API(ngx.create, Make, CreateFeature);
    API(ngx.evaluate, Eval, EvaluateFeature);
    API(ngx.release, FreeF, ReleaseFeature);
    API(ngx.shutdown, Finish, Shutdown1);
    static Info info;
    wchar_t tmp[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, tmp);
    require(n && n < MAX_PATH, "temp path");
    CHECK(init("fc8d3d80-9aec-4911-b239-2faaa1b37a2d", 0, "1.0", tmp, device, 0x15, &info));
    for (ngx.reversed = 1; ngx.reversed >= 0; --ngx.reversed) {
        Params *p = parameters();
        SU("probe.i", 9876);
        SF("probe.f", 2.5f);
        uint64_t i = 0, f = 0;
        ((Get)p->v[ngx.reversed ? 12 : 11])(p, "probe.i", &i);
        ((Get)p->v[ngx.reversed ? 14 : 9])(p, "probe.f", &f);
        CHECK(ngx.destroy(p));
        if (i == 9876 && f == 0x40200000)
            break;
    }
    require(ngx.reversed >= 0, "unrecognized NGX parameter layout");
    Params *caps = NULL;
    CHECK(capabilities(&caps));
    require(caps != NULL, "missing capability parameters");
    Get get = (Get)caps->v[ngx.reversed ? 11 : 12];
    uint64_t scale = 0, generate = 0;
    CHECK(get(caps, "SuperSampling.Available", &scale));
    ngx.supports_fg = get(caps, "FrameGeneration.Available", &generate) == 1 && generate == 1;
    CHECK(ngx.destroy(caps));
    require(scale == 1, "upscaler unavailable");
}

// One allocator, command list and set of parameter maps per in-flight frame.
// Only reuse a slot after the fence for its entire batch has completed.
typedef struct {
    ID3D12CommandAllocator *allocator;
    ID3D12GraphicsCommandList *list;
    Params *params[FEATURES];
} Slot;

typedef struct {
    const char *mode;
    int combined, slots;
    ID3D12Device *device;
    ID3D12CommandQueue *queue;
    ID3D12Fence *fence;
    UINT64 value;
    HANDLE event;
    Slot slot[MAX_BATCH];
    void *feature[FEATURES];
    ID3D12DescriptorHeap *heap;
    ID3D12Resource *image[TEXTURES];
    D3D12_CPU_DESCRIPTOR_HANDLE rtv[TEXTURES];
    ID3D12QueryHeap *queries;
    ID3D12Resource *ticks;
    UINT64 gpu_hz;
} Probe;

static ID3D12GraphicsCommandList *begin(Slot *slot) {
    CHECK(ID3D12CommandAllocator_Reset(slot->allocator));
    CHECK(ID3D12GraphicsCommandList_Reset(slot->list, slot->allocator, NULL));
    return slot->list;
}

static void submit(Probe *b, ID3D12GraphicsCommandList *list) {
    CHECK(ID3D12GraphicsCommandList_Close(list));
    ID3D12CommandList *command = (ID3D12CommandList *)list;
    ID3D12CommandQueue_ExecuteCommandLists(b->queue, 1, &command);
}

static void drain(Probe *b) {
    ++b->value;
    CHECK(ID3D12CommandQueue_Signal(b->queue, b->fence, b->value));
    if (ID3D12Fence_GetCompletedValue(b->fence) < b->value) {
        CHECK(ID3D12Fence_SetEventOnCompletion(b->fence, b->value, b->event));
        require(WaitForSingleObject(b->event, 30000) == WAIT_OBJECT_0, "fence wait failed");
    }
    require(ID3D12Fence_GetCompletedValue(b->fence) == b->value, "device removed");
}

static ID3D12Resource *readback(Probe *b, UINT64 bytes) {
    D3D12_HEAP_PROPERTIES props = {
        .Type = D3D12_HEAP_TYPE_READBACK, .CreationNodeMask = 1, .VisibleNodeMask = 1};
    D3D12_RESOURCE_DESC desc = {.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER,
                                .Width = bytes,
                                .Height = 1,
                                .DepthOrArraySize = 1,
                                .MipLevels = 1,
                                .SampleDesc.Count = 1,
                                .Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    ID3D12Resource *buffer;
    CHECK(ID3D12Device_CreateCommittedResource(b->device, &props, 0, &desc, D3D12_RESOURCE_STATE_COPY_DEST,
                                               NULL, &IID_ID3D12Resource, (void **)&buffer));
    return buffer;
}

static void transition(ID3D12GraphicsCommandList *list, ID3D12Resource *image, D3D12_RESOURCE_STATES before,
                       D3D12_RESOURCE_STATES after) {
    D3D12_RESOURCE_BARRIER bar = {
        .Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        .Transition = {.pResource = image, .StateBefore = before, .StateAfter = after}};
    ID3D12GraphicsCommandList_ResourceBarrier(list, 1, &bar);
}

static DXGI_FORMAT format(int i) {
    if (i == DEPTH)
        return DXGI_FORMAT_R32_FLOAT;
    if (i < COLOR)
        return DXGI_FORMAT_R16G16_FLOAT;
    if (i < REAL || i == SCALED)
        return DXGI_FORMAT_R16G16B16A16_FLOAT;
    return DXGI_FORMAT_R8G8B8A8_UNORM;
}

// Six immutable positions in each resolution. Only the combined workload
// consumes a separate full-size reference image, as in metal-direct.m.
static void prepare_images(Probe *b, ID3D12GraphicsCommandList *list) {
    D3D12_DESCRIPTOR_HEAP_DESC heap = {.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV, .NumDescriptors = TEXTURES};
    CHECK(ID3D12Device_CreateDescriptorHeap(b->device, &heap, &IID_ID3D12DescriptorHeap, (void **)&b->heap));
    D3D12_CPU_DESCRIPTOR_HANDLE first;
    b->heap->lpVtbl->GetCPUDescriptorHandleForHeapStart(b->heap, &first);
    UINT step = ID3D12Device_GetDescriptorHandleIncrementSize(b->device, heap.Type);
    D3D12_HEAP_PROPERTIES props = {
        .Type = D3D12_HEAP_TYPE_DEFAULT, .CreationNodeMask = 1, .VisibleNodeMask = 1};
    for (int i = 0; i < TEXTURES; ++i) {
        if (!b->combined && i >= REAL && i != SCALED)
            continue;
        D3D12_RESOURCE_DESC desc = {.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                                    .Width = i < REAL ? W : OUT_W,
                                    .Height = i < REAL ? H : OUT_H,
                                    .MipLevels = 1,
                                    .DepthOrArraySize = 1,
                                    .SampleDesc.Count = 1,
                                    .Format = format(i),
                                    .Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET};
        if (i >= SCALED)
            desc.Flags |= D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        CHECK(ID3D12Device_CreateCommittedResource(b->device, &props, 0, &desc,
                                                   D3D12_RESOURCE_STATE_RENDER_TARGET, NULL,
                                                   &IID_ID3D12Resource, (void **)&b->image[i]));
        b->rtv[i].ptr = first.ptr + step * i;
        ID3D12Device_CreateRenderTargetView(b->device, b->image[i], NULL, b->rtv[i]);
        if (i >= SCALED) {
            transition(list, b->image[i], D3D12_RESOURCE_STATE_RENDER_TARGET,
                       D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            continue;
        }
        float red[] = {.75f, .10f, .05f, 1}, green[] = {.05f, .80f, .05f, 1};
        float depth[] = {.5f, 0, 0, 0}, motion[] = {i == LEFT_MOTION ? 16.f : -16.f, 0, 0, 0};
        ID3D12GraphicsCommandList_ClearRenderTargetView(list, b->rtv[i],
                                                        i == DEPTH  ? depth
                                                        : i < COLOR ? motion
                                                                    : red,
                                                        0, NULL);
        if (i >= COLOR) {
            int edge = i < REAL ? 320 + 16 * (i - COLOR) : 480 + 24 * (i - REAL);
            D3D12_RECT rect = {edge, 0, (LONG)desc.Width, (LONG)desc.Height};
            ID3D12GraphicsCommandList_ClearRenderTargetView(list, b->rtv[i], green, 1, &rect);
        }
        transition(list, b->image[i], D3D12_RESOURCE_STATE_RENDER_TARGET,
                   D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
    }
}

static void setup(Probe *b, int batch, int timestamps) {
    b->mode = b->combined ? "combined" : "upscale";
    b->slots = batch;
    require(!b->combined || ngx.supports_fg, "frame generation unavailable");
    ID3D12Device *device = b->device;
    D3D12_COMMAND_QUEUE_DESC desc = {.Type = D3D12_COMMAND_LIST_TYPE_DIRECT};
    CHECK(ID3D12Device_CreateCommandQueue(device, &desc, &IID_ID3D12CommandQueue, (void **)&b->queue));
    CHECK(ID3D12Device_CreateFence(device, 0, D3D12_FENCE_FLAG_NONE, &IID_ID3D12Fence, (void **)&b->fence));
    b->event = CreateEventW(NULL, FALSE, FALSE, NULL);
    require(b->event != NULL, "fence event");
    if (timestamps) {
        CHECK(ID3D12CommandQueue_GetTimestampFrequency(b->queue, &b->gpu_hz));
        require(b->gpu_hz != 0, "GPU timestamp frequency");
        D3D12_QUERY_HEAP_DESC queries = {.Type = D3D12_QUERY_HEAP_TYPE_TIMESTAMP, .Count = 2 * batch};
        CHECK(ID3D12Device_CreateQueryHeap(device, &queries, &IID_ID3D12QueryHeap, (void **)&b->queries));
        b->ticks = readback(b, 2 * batch * sizeof(UINT64));
    }
    for (int i = 0; i < batch; ++i) {
        Slot *slot = &b->slot[i];
        CHECK(ID3D12Device_CreateCommandAllocator(device, desc.Type, &IID_ID3D12CommandAllocator,
                                                  (void **)&slot->allocator));
        CHECK(ID3D12Device_CreateCommandList(device, 0, desc.Type, slot->allocator, NULL,
                                             &IID_ID3D12GraphicsCommandList, (void **)&slot->list));
        if (i != 0)
            CHECK(ID3D12GraphicsCommandList_Close(slot->list));
        for (int fg = 0; fg <= b->combined; ++fg)
            slot->params[fg] = parameters();
    }

    ID3D12GraphicsCommandList *list = b->slot[0].list;
    for (int fg = 0; fg <= b->combined; ++fg) {
        Params *p = b->slot[0].params[fg];
        SU("CreationNodeMask", 1);
        SU("VisibilityNodeMask", 1);
        SU("Width", fg ? OUT_W : W);
        SU("Height", fg ? OUT_H : H);
        if (fg) {
            SU("DLSSG.BackbufferFormat", DXGI_FORMAT_R8G8B8A8_UNORM);
            SU("DLSSG.InternalWidth", W);
            SU("DLSSG.InternalHeight", H);
            SU("DLSSG.DynamicResolution", 0);
        } else {
            SU("OutWidth", OUT_W);
            SU("OutHeight", OUT_H);
            SI("PerfQualityValue", 2);
            SI("DLSS.Feature.Create.Flags", 11); // HDR, low-resolution motion, reversed depth
            SI("DLSS.Enable.Output.Subrects", 0);
        }
        CHECK(ngx.create(list, fg ? 11 : 1, p, &b->feature[fg]));
        require(b->feature[fg] != NULL, "feature creation");
    }
    prepare_images(b, list);
    submit(b, list);
    drain(b);
}

static void cleanup(Probe *b) {
    for (int fg = b->combined; fg >= 0; --fg)
        CHECK(ngx.release(b->feature[fg]));
    for (int i = 0; i < b->slots; ++i) {
        Slot *slot = &b->slot[i];
        for (int fg = 0; fg <= b->combined; ++fg)
            CHECK(ngx.destroy(slot->params[fg]));
        ID3D12GraphicsCommandList_Release(slot->list);
        ID3D12CommandAllocator_Release(slot->allocator);
    }
    if (b->queries) {
        ID3D12QueryHeap_Release(b->queries);
        ID3D12Resource_Release(b->ticks);
    }
    for (int i = 0; i < TEXTURES; ++i)
        if (b->image[i])
            ID3D12Resource_Release(b->image[i]);
    ID3D12DescriptorHeap_Release(b->heap);
    ID3D12Fence_Release(b->fence);
    CloseHandle(b->event);
    ID3D12CommandQueue_Release(b->queue);
}

static void encode(Probe *b, Slot *slot, int pos, int dir, int reset) {
    ID3D12GraphicsCommandList *list = slot->list;
    ID3D12Resource *motion = b->image[dir > 0 ? RIGHT_MOTION : LEFT_MOTION];
    Params *p = slot->params[UPSCALE];
    SR("Color", b->image[COLOR + pos]);
    SR("MotionVectors", motion);
    SR("Depth", b->image[DEPTH]);
    SR("Output", b->image[SCALED]);
    SR("ExposureTexture", NULL);
    SF("Jitter.Offset.X", 0);
    SF("Jitter.Offset.Y", 0);
    SF("MV.Scale.X", 1);
    SF("MV.Scale.Y", 1);
    SI("Reset", reset);
    SF("Sharpness", 0);
    SU("DLSS.Render.Subrect.Dimensions.Width", W);
    SU("DLSS.Render.Subrect.Dimensions.Height", H);
    SF("DLSS.Pre.Exposure", 1);
    SF("DLSS.Exposure.Scale", 1);
    SF("FrameTimeDeltaInMsec", 33.33f);
    CHECK(ngx.evaluate(list, b->feature[UPSCALE], p, NULL));
    if (b->combined) {
        static float ident[16] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1};
        p = slot->params[INTERPOLATE];
        SR("DLSSG.Backbuffer", b->image[REAL + pos]);
        SR("DLSSG.MVecs", motion);
        SR("DLSSG.Depth", b->image[DEPTH]);
        SR("DLSSG.OutputInterpolated", b->image[GENERATED]);
        SR("DLSSG.UI", NULL);
        SR("DLSSG.HUDLess", NULL);
        SR("DLSSG.UIAlpha", NULL);
        SR("DLSSG.OutputReal", NULL);
        SR("DLSSG.OutputDisableInterpolation", NULL);
        SR("DLSSG.BidirectionalDistortionField", NULL);
        SU("DLSSG.MultiFrameCount", 1);
        SU("DLSSG.MultiFrameIndex", 1);
        SP("DLSSG.CameraViewToClip", ident);
        SP("DLSSG.ClipToCameraView", ident);
        SP("DLSSG.ClipToLensClip", ident);
        SP("DLSSG.ClipToPrevClip", ident);
        SP("DLSSG.PrevClipToClip", ident);
        SF("DLSSG.CameraNear", .1f);
        SF("DLSSG.CameraFar", 1000);
        SF("DLSSG.CameraFOV", 1);
        SF("DLSSG.CameraAspectRatio", 16.f / 9);
        SF("DLSSG.CameraRightX", 1);
        SF("DLSSG.CameraUpY", 1);
        SF("DLSSG.CameraFwdZ", 1);
        SF("DLSSG.JitterOffsetX", 0);
        SF("DLSSG.JitterOffsetY", 0);
        SF("DLSSG.MvecScaleX", 1);
        SF("DLSSG.MvecScaleY", 1);
        SU("DLSSG.ColorBuffersHDR", 0);
        SU("DLSSG.DepthInverted", 1);
        SU("DLSSG.CameraMotionIncluded", 1);
        SU("DLSSG.Reset", reset);
        SU("DLSSG.NotRenderingGameFrames", 0);
        SU("DLSSG.OrthoProjection", 0);
        SU("DLSSG.MvecDilated", 0);
        SU("DLSSG.MvecJittered", 0);
        SU("DLSSG.MenuDetectionEnabled", 0);
        SU("DLSSG.MVecsSubrectWidth", W);
        SU("DLSSG.MVecsSubrectHeight", H);
        SU("DLSSG.DepthSubrectWidth", W);
        SU("DLSSG.DepthSubrectHeight", H);
        SU("DLSSG.MVecsSubrectBaseX", 0);
        SU("DLSSG.MVecsSubrectBaseY", 0);
        SU("DLSSG.DepthSubrectBaseX", 0);
        SU("DLSSG.DepthSubrectBaseY", 0);

        CHECK(ngx.evaluate(list, b->feature[INTERPOLATE], p, NULL));
    }
    // One output per feature is reused by successive command lists.
    D3D12_RESOURCE_BARRIER bars[] = {
        {.Type = D3D12_RESOURCE_BARRIER_TYPE_UAV, .UAV.pResource = b->image[SCALED]},
        {.Type = D3D12_RESOURCE_BARRIER_TYPE_UAV, .UAV.pResource = b->image[GENERATED]}};
    ID3D12GraphicsCommandList_ResourceBarrier(list, b->combined ? 2 : 1, bars);
}

static int edge(const void *row, int generated, int expected) {
    const uint8_t *bytes = row;
    const int16_t *half = row;
    int first = -1, red = 0, green = 0;
    // Positive binary16 bit patterns sort in value order. Only accept finite
    // dominant channels at least 0.25 (0x3400), matching metal-direct.m.
    const int threshold = generated ? 61 : 0x3400;
    for (int i = 0; i < OUT_W; ++i) {
        int r = generated ? bytes[4 * i] : half[4 * i];
        int g = generated ? bytes[4 * i + 1] : half[4 * i + 1];
        if (g > r && g >= threshold && g < 0x7c00) {
            if (first == -1)
                first = i;
            ++green;
        } else if (r > g && r >= threshold && r < 0x7c00)
            ++red;
    }
    printf(" %s=%d(red=%d,green=%d)", generated ? "FG" : "SR", first, red, green);
    return first == expected && red == expected && green == OUT_W - expected;
}

static void copy_row(ID3D12GraphicsCommandList *list, ID3D12Resource *dest, ID3D12Resource *src, int index) {
    D3D12_TEXTURE_COPY_LOCATION from = {.pResource = src, .Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
    D3D12_TEXTURE_COPY_LOCATION to = {
        .pResource = dest,
        .Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        .PlacedFootprint = {.Offset = index == GENERATED ? OUT_W * 8 : 0,
                            .Footprint = {.Format = format(index),
                                          .Width = OUT_W,
                                          .Height = 1,
                                          .Depth = 1,
                                          .RowPitch = OUT_W * (index == GENERATED ? 4 : 8)}}};
    D3D12_BOX box = {0, OUT_H / 2, 0, OUT_W, OUT_H / 2 + 1, 1};
    transition(list, src, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
    ID3D12GraphicsCommandList_CopyTextureRegion(list, &to, 0, 0, 0, &from, &box);
    transition(list, src, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
}

static int validate(Probe *b) {
    ID3D12Resource *row = readback(b, OUT_W * 12);
    int scales = 0, midpoints = 0;
    for (int dir = 1; dir >= -1; dir -= 2) {
        for (int i = 0; i < POSITIONS; ++i) {
            int pos = dir > 0 ? i : POSITIONS - i - 1;
            ID3D12GraphicsCommandList *list = begin(&b->slot[0]);
            float blue[] = {0, 0, 1, 1};
            for (int k = SCALED; k <= SCALED + b->combined; ++k) {
                transition(list, b->image[k], D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                           D3D12_RESOURCE_STATE_RENDER_TARGET);
                ID3D12GraphicsCommandList_ClearRenderTargetView(list, b->rtv[k], blue, 0, NULL);
                transition(list, b->image[k], D3D12_RESOURCE_STATE_RENDER_TARGET,
                           D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            }
            encode(b, &b->slot[0], pos, dir, i == 0);
            copy_row(list, row, b->image[SCALED], SCALED);
            if (b->combined)
                copy_row(list, row, b->image[GENERATED], GENERATED);
            submit(b, list);
            drain(b);
            uint8_t *pixels;
            CHECK(ID3D12Resource_Map(row, 0, NULL, (void **)&pixels));
            int current = 480 + pos * 24;
            printf("PIXELS mode=%s dir=%d frame=%d real=%d", b->mode, dir, i, current);
            scales += edge(pixels, 0, current);
            if (b->combined) {
                int ok = edge(pixels + OUT_W * 8, 1, current - dir * 12);
                if (i >= SEED_FRAMES)
                    midpoints += ok;
            }
            putchar('\n');
            ID3D12Resource_Unmap(row, 0, NULL);
        }
    }
    ID3D12Resource_Release(row);
    printf("RESULT mode=%s upscaled=%d/14 midpoints=%d/%d\n", b->mode, scales, midpoints,
           b->combined ? 8 : 0);
    return scales == 14 && (!b->combined || midpoints == 8);
}

static int compare_time(const void *a, const void *b) {
    double diff = *(const double *)a - *(const double *)b;
    return (diff > 0) - (diff < 0);
}

// One submission per input frame, one fence per block. Wall time includes
// enqueue + drain only. Opt-in timestamps use one resolve at the end of each
// block. Compare wall times without queries to avoid timing the instrumentation.
static void measure(Probe *b, const char *phase, int start, int count, int batch, int samples) {
    double *gpu = b->queries ? calloc(count, sizeof(double)) : NULL;
    double *block = calloc(count, sizeof(double));
    require((gpu || !b->queries) && block, "measurement storage");
    int blocks = 0;
    double enqueue = 0, wait = 0, total_gpu = 0;
    for (int base = 0; base < count; base += batch) {
        int n = count - base < batch ? count - base : batch;
        double t0 = now_ms();
        for (int i = 0; i < n; ++i) {
            int frame = start + base + i;
            int step = frame % PERIOD;
            int pos = step < POSITIONS ? step : PERIOD - step;
            int dir = (step > 0 && step < POSITIONS) || frame == 0 ? 1 : -1;
            ID3D12GraphicsCommandList *list = begin(&b->slot[i]);
            if (gpu)
                ID3D12GraphicsCommandList_EndQuery(list, b->queries, D3D12_QUERY_TYPE_TIMESTAMP, 2 * i);
            encode(b, &b->slot[i], pos, dir, frame == 0);
            if (gpu) {
                ID3D12GraphicsCommandList_EndQuery(list, b->queries, D3D12_QUERY_TYPE_TIMESTAMP, 2 * i + 1);
                if (i == n - 1)
                    ID3D12GraphicsCommandList_ResolveQueryData(list, b->queries, D3D12_QUERY_TYPE_TIMESTAMP,
                                                               0, 2 * n, b->ticks, 0);
            }
            submit(b, list);
        }
        double t1 = now_ms();
        drain(b);
        double t2 = now_ms();
        enqueue += t1 - t0;
        wait += t2 - t1;
        block[blocks++] = (t2 - t0) / n;
        if (gpu) {
            UINT64 *ticks;
            CHECK(ID3D12Resource_Map(b->ticks, 0, NULL, (void **)&ticks));
            for (int i = 0; i < n; ++i) {
                require(ticks[2 * i + 1] > ticks[2 * i], "unavailable GPU timestamps");
                gpu[base + i] = (ticks[2 * i + 1] - ticks[2 * i]) * 1000.0 / b->gpu_hz;
                total_gpu += gpu[base + i];
            }
            ID3D12Resource_Unmap(b->ticks, 0, NULL);
        }
    }
    if (samples) {
        for (int i = 0; i < count; ++i) {
            printf("SAMPLE mode=%s phase=%s frame=%d block_wall_ms_per_frame=%.4f ", b->mode, phase, i,
                   block[i / batch]);
            if (gpu)
                printf("gpu_ms=%.4f\n", gpu[i]);
            else
                puts("gpu_ms=nan");
        }
    }
    qsort(block, blocks, sizeof(double), compare_time);
    printf("TIME mode=%s phase=%s frames=%d batch=%d blocks=%d wall_ms=%.4f enqueue_ms=%.4f "
           "wait_ms=%.4f block_wall_p50_ms=%.4f block_wall_p95_ms=%.4f ",
           b->mode, phase, count, batch, blocks, (enqueue + wait) / count, enqueue / count, wait / count,
           block[(blocks - 1) / 2], block[(95 * blocks - 1) / 100]);
    if (gpu) {
        qsort(gpu, count, sizeof(double), compare_time);
        printf("gpu_ms=%.4f gpu_p50_ms=%.4f gpu_p95_ms=%.4f\n", total_gpu / count, gpu[(count - 1) / 2],
               gpu[(95 * count - 1) / 100]);
    } else
        puts("gpu_ms=nan gpu_p50_ms=nan gpu_p95_ms=nan");
    free(gpu);
    free(block);
}

static int usage(const char *program) {
    fprintf(stderr,
            "usage: %s [--mode both|upscale|combined] [--warmup 20] [--frames 120] "
            "[--batch 6] [--samples] [--timestamps]\n",
            program);
    return 2;
}

int main(int argc, char **argv) {
    int frames = 120, warmup = 20, batch = 6, samples = 0, timestamps = 0;
    const char *mode = "both";
    for (int i = 1; i < argc; ++i) {
        const char *key = argv[i];
        if (!strcmp(key, "--samples")) {
            samples = 1;
            continue;
        }
        if (!strcmp(key, "--timestamps")) {
            timestamps = 1;
            continue;
        }
        if (++i == argc)
            return usage(argv[0]);
        if (!strcmp(key, "--mode")) {
            mode = argv[i];
            if (strcmp(mode, "upscale") && strcmp(mode, "combined") && strcmp(mode, "both"))
                return usage(argv[0]);
            continue;
        }
        char *end;
        long n = strtol(argv[i], &end, 10);
        if (*end || n < 1 || n > 1000000)
            return usage(argv[0]);
        if (!strcmp(key, "--frames"))
            frames = (int)n;
        else if (!strcmp(key, "--warmup"))
            warmup = (int)n;
        else if (!strcmp(key, "--batch") && n <= MAX_BATCH)
            batch = (int)n;
        else
            return usage(argv[0]);
    }
    setbuf(stdout, NULL);
    ID3D12Device *device;
    CHECK(D3D12CreateDevice(NULL, D3D_FEATURE_LEVEL_12_0, &IID_ID3D12Device, (void **)&device));
    start_ngx(device);
    printf("DEVICE name=\"D3DMetal\" input=1280x720 output=1920x1080 present=off timing=ms_per_input_frame "
           "timestamps=%d\n",
           timestamps);
    int ok = 1;
    for (int combined = 0; combined <= 1; ++combined) {
        if (!strcmp(mode, combined ? "upscale" : "combined"))
            continue;
        Probe b = {.device = device, .combined = combined};
        double t0 = now_ms();
        setup(&b, batch, timestamps);
        printf("SETUP mode=%s setup_ms=%.3f\n", b.mode, now_ms() - t0);
        measure(&b, "warmup", 0, warmup, 1, samples);
        measure(&b, "serial", warmup, frames, 1, samples);
        measure(&b, "batched", warmup + frames, frames, batch, samples);
        if (!validate(&b))
            ok = 0;
        cleanup(&b);
    }
    CHECK(ngx.shutdown(device));
    ID3D12Device_Release(device);
    return ok ? 0 : 3;
}
