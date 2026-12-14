// Adapted from mathiash98/vodka-macos f1fa732 (GPL-3.0). See docs/macos.md.
// A standalone Windows smoke test. No game files or shader caches needed.
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_2.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <cpuid.h>
#include <immintrin.h>
#include <stdint.h>

#define CHECK(call) do { \
    HRESULT hr = (call); \
    if (FAILED(hr)) { fprintf(stderr, "%s failed: 0x%08lx\n", #call, (unsigned long)hr); return 1; } \
} while (0)

// Compile the probe itself for baseline x64 so it can report missing features.
__attribute__((target("avx2"), noinline))
static void add_lanes(unsigned *lanes) {
    __m256i input = _mm256_loadu_si256((const __m256i *)lanes);
    _mm256_storeu_si256((__m256i *)lanes, _mm256_add_epi32(input, _mm256_set1_epi32(17)));
}

// Match launcher/src-tauri/src/cpu.rs, including usable XMM and YMM state.
static int check_cpu(void) {
    unsigned a, b, c, d, basic = 0, extended = 0, structured = 0;
    if (__get_cpuid(1, &a, &b, &c, &d)) basic = c;
    if (__get_cpuid(0x80000001, &a, &b, &c, &d)) extended = c;
    if (__get_cpuid_count(7, 0, &a, &b, &c, &d)) structured = b;
    unsigned state = 0;
    if ((basic & bit_XSAVE) && (basic & bit_OSXSAVE))
        __asm__("xgetbv" : "=a"(state), "=d"(d) : "c"(0));
    const struct { const char *name; unsigned available; } features[] = {
        {"avx2", structured & bit_AVX2}, {"avx", basic & bit_AVX},
        {"bmi1", structured & bit_BMI}, {"bmi2", structured & bit_BMI2},
        {"f16c", basic & bit_F16C}, {"fma", basic & bit_FMA},
        {"lzcnt", extended & bit_LZCNT}, {"movbe", basic & bit_MOVBE},
        {"xsave", basic & bit_XSAVE}, {"sse3", basic & bit_SSE3},
        {"ssse3", basic & bit_SSSE3}, {"sse4.1", basic & bit_SSE4_1},
        {"sse4.2", basic & bit_SSE4_2}, {"popcnt", basic & bit_POPCNT},
        {"cmpxchg16b", basic & bit_CMPXCHG16B}, {"OS XMM/YMM state", (state & 6) == 6}
    };
    int missing = 0;
    for (size_t i = 0; i < sizeof(features) / sizeof(features[0]); ++i) {
        if (!features[i].available) {
            fprintf(stderr, "x86-64-v3 missing: %s\n", features[i].name);
            missing = 1;
        }
    }
    if (missing) return 1;
    unsigned lanes[8] = {0, 1, 2, 3, 4, 5, 6, 7};
    add_lanes(lanes);
    for (unsigned i = 0; i < 8; ++i) {
        if (lanes[i] != i + 17) {
            fprintf(stderr, "AVX2 integer add failed in lane %u\n", i);
            return 1;
        }
    }
    puts("x86-64-v3 feature checks and AVX2 integer add passed");
    return 0;
}

// Query the translated adapter. The native Metal feature set can differ.
static int check_features(ID3D12Device *device) {
    D3D12_FEATURE_DATA_SHADER_MODEL model = { .HighestShaderModel = D3D_SHADER_MODEL_6_6 };
    D3D12_FEATURE_DATA_D3D12_OPTIONS binding = {0};
    D3D12_FEATURE_DATA_D3D12_OPTIONS1 waves = {0};
    D3D12_FEATURE_DATA_D3D12_OPTIONS12 barriers = {0};
    CHECK(ID3D12Device_CheckFeatureSupport(device, D3D12_FEATURE_SHADER_MODEL, &model, sizeof(model)));
    CHECK(ID3D12Device_CheckFeatureSupport(device, D3D12_FEATURE_D3D12_OPTIONS, &binding, sizeof(binding)));
    CHECK(ID3D12Device_CheckFeatureSupport(device, D3D12_FEATURE_D3D12_OPTIONS1, &waves, sizeof(waves)));
    CHECK(ID3D12Device_CheckFeatureSupport(device, D3D12_FEATURE_D3D12_OPTIONS12, &barriers, sizeof(barriers)));
    printf("D3D12: SM %u.%u, resource binding tier %u, wave ops %s (%u-%u lanes), enhanced barriers %s\n",
           model.HighestShaderModel >> 4, model.HighestShaderModel & 15, binding.ResourceBindingTier,
           waves.WaveOps ? "yes" : "no", waves.WaveLaneCountMin, waves.WaveLaneCountMax,
           barriers.EnhancedBarriersSupported ? "yes" : "no");
    if (model.HighestShaderModel < D3D_SHADER_MODEL_6_6 ||
        binding.ResourceBindingTier < D3D12_RESOURCE_BINDING_TIER_3 || !waves.WaveOps ||
        !waves.WaveLaneCountMin || waves.WaveLaneCountMin > 32 || waves.WaveLaneCountMax < 32 ||
        !barriers.EnhancedBarriersSupported) {
        fprintf(stderr, "Puffin needs SM 6.6, binding tier 3, wave32 and enhanced barriers\n");
        return 1;
    }
    ID3D12Device10 *device10;
    CHECK(ID3D12Device_QueryInterface(device, &IID_ID3D12Device10, (void **)&device10));
    ID3D12Device10_Release(device10);
    return 0;
}

// Exercise the translated queue and wait for GPU completion before mapping.
static int check_copy(ID3D12Device *device) {
    enum { size = 4096 };
    ID3D12CommandQueue *queue;
    ID3D12CommandAllocator *allocator;
    ID3D12GraphicsCommandList *list;
    ID3D12Fence *fence;
    ID3D12Resource *upload, *readback;
    D3D12_COMMAND_QUEUE_DESC desc = { .Type = D3D12_COMMAND_LIST_TYPE_DIRECT };
    CHECK(ID3D12Device_CreateCommandQueue(device, &desc, &IID_ID3D12CommandQueue, (void **)&queue));
    CHECK(ID3D12Device_CreateCommandAllocator(device, desc.Type, &IID_ID3D12CommandAllocator, (void **)&allocator));
    CHECK(ID3D12Device_CreateCommandList(device, 0, desc.Type, allocator, NULL,
                                        &IID_ID3D12GraphicsCommandList, (void **)&list));
    ID3D12GraphicsCommandList7 *list7;
    CHECK(ID3D12GraphicsCommandList_QueryInterface(list, &IID_ID3D12GraphicsCommandList7, (void **)&list7));
    ID3D12GraphicsCommandList7_Release(list7);
    CHECK(ID3D12Device_CreateFence(device, 0, D3D12_FENCE_FLAG_NONE, &IID_ID3D12Fence, (void **)&fence));

    D3D12_RESOURCE_DESC buffer = {
        .Dimension = D3D12_RESOURCE_DIMENSION_BUFFER, .Width = size, .Height = 1,
        .DepthOrArraySize = 1, .MipLevels = 1, .SampleDesc.Count = 1, .Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR
    };
    D3D12_HEAP_PROPERTIES heap = { .Type = D3D12_HEAP_TYPE_UPLOAD, .CreationNodeMask = 1, .VisibleNodeMask = 1 };
    CHECK(ID3D12Device_CreateCommittedResource(device, &heap, D3D12_HEAP_FLAG_NONE, &buffer,
        D3D12_RESOURCE_STATE_GENERIC_READ, NULL, &IID_ID3D12Resource, (void **)&upload));
    heap.Type = D3D12_HEAP_TYPE_READBACK;
    CHECK(ID3D12Device_CreateCommittedResource(device, &heap, D3D12_HEAP_FLAG_NONE, &buffer,
        D3D12_RESOURCE_STATE_COPY_DEST, NULL, &IID_ID3D12Resource, (void **)&readback));
    unsigned char expected[size];
    for (int i = 0; i < size; ++i) expected[i] = (unsigned char)(i ^ (i >> 8));
    // A nonzero seed for two ten-word budgets and a separate zero source.
    enum { words = 10, bytes = words * sizeof(UINT), result = size - 2 * bytes };
    memset(expected + 128, 0, bytes);
    void *mapped;
    D3D12_RANGE empty = {0, 0};
    CHECK(ID3D12Resource_Map(upload, 0, &empty, &mapped));
    memcpy(mapped, expected, size);
    ID3D12Resource_Unmap(upload, 0, NULL);
    ID3D12GraphicsCommandList_CopyBufferRegion(list, readback, 0, upload, 0, result);

    // A/B the indirect clamp reset. Some D3DMetal versions accept an
    // immediate write but leave the old counters in the device buffer.
    ID3D12GraphicsCommandList2 *list2;
    CHECK(ID3D12GraphicsCommandList_QueryInterface(list, &IID_ID3D12GraphicsCommandList2, (void **)&list2));
    ID3D12Resource *budget;
    heap.Type = D3D12_HEAP_TYPE_DEFAULT;
    buffer.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    CHECK(ID3D12Device_CreateCommittedResource(device, &heap, D3D12_HEAP_FLAG_NONE, &buffer,
        D3D12_RESOURCE_STATE_COPY_DEST, NULL, &IID_ID3D12Resource, (void **)&budget));
    ID3D12GraphicsCommandList_CopyBufferRegion(list, budget, 0, upload, 16, 2 * bytes);
    D3D12_RESOURCE_BARRIER barrier = {
        .Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        .Transition = { .pResource = budget, .StateBefore = D3D12_RESOURCE_STATE_COPY_DEST,
                        .StateAfter = D3D12_RESOURCE_STATE_UNORDERED_ACCESS }
    };
    ID3D12GraphicsCommandList_ResourceBarrier(list, 1, &barrier);
    barrier.Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_DEST;
    ID3D12GraphicsCommandList_ResourceBarrier(list, 1, &barrier);
    D3D12_WRITEBUFFERIMMEDIATE_PARAMETER writes[words];
    for (int i = 0; i < words; ++i) {
        writes[i].Dest = ID3D12Resource_GetGPUVirtualAddress(budget) + i * sizeof(UINT);
        writes[i].Value = 0;
    }
    ID3D12GraphicsCommandList2_WriteBufferImmediate(list2, words, writes, NULL);
    ID3D12GraphicsCommandList_CopyBufferRegion(list, budget, bytes, upload, 128, bytes);
    barrier.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_DEST;
    barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
    ID3D12GraphicsCommandList_ResourceBarrier(list, 1, &barrier);
    ID3D12GraphicsCommandList_CopyBufferRegion(list, readback, result, budget, 0, 2 * bytes);
    CHECK(ID3D12GraphicsCommandList_Close(list));
    ID3D12CommandList *commands = (ID3D12CommandList *)list;
    ID3D12CommandQueue_ExecuteCommandLists(queue, 1, &commands);
    CHECK(ID3D12CommandQueue_Signal(queue, fence, 1));
    ULONGLONG start = GetTickCount64();
    while (ID3D12Fence_GetCompletedValue(fence) == 0 && GetTickCount64() - start < 10000) Sleep(1);
    if (ID3D12Fence_GetCompletedValue(fence) != 1) {
        fprintf(stderr, "D3D12 fence timed out or device was removed\n");
        return 1;
    }
    CHECK(ID3D12Resource_Map(readback, 0, NULL, &mapped));
    const unsigned char *counters = (const unsigned char *)mapped + result;
    int immediate = memcmp(counters, expected + 128, bytes);
    int copied = memcmp(counters + bytes, expected + 128, bytes);
    printf("Indirect reset: WriteBufferImmediate=%s CopyBufferRegion=%s\n",
           immediate ? "failed" : "ok", copied ? "failed" : "ok");
    int mismatch = memcmp(mapped, expected, result) || copied;
    ID3D12GraphicsCommandList2_Release(list2);
    ID3D12Resource_Release(budget);
    ID3D12Resource_Unmap(readback, 0, &empty);
    ID3D12Resource_Release(readback);
    ID3D12Resource_Release(upload);
    ID3D12Fence_Release(fence);
    ID3D12GraphicsCommandList_Release(list);
    ID3D12CommandAllocator_Release(allocator);
    ID3D12CommandQueue_Release(queue);
    if (mismatch) {
        fprintf(stderr, "D3D12 readback mismatch\n");
        return 1;
    }
    puts("D3D12 copy, fence and readback passed");
    return 0;
}

// The renderer relies on 4 KiB dirty ranges. Touch alternating pages,
// then rearm the same ones to catch broken reset or coarser host tracking.
// Only time the writes themselves, after committing the backing pages.
static int check_write_watch(void) {
    enum { page = 4096, pages = 64, bytes = page * pages, rounds = 32 };
    unsigned char *memory = VirtualAlloc(NULL, bytes, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE);
    if (!memory) {
        fprintf(stderr, "MEM_WRITE_WATCH allocation failed (%lu)\n", GetLastError());
        return 1;
    }
    int result = 1;
    void *dirty[pages];
    LARGE_INTEGER frequency, start, end;
    LONGLONG ticks = 0;
    ULONG width = 0;
    memset(memory, 0xff, bytes);
    if (ResetWriteWatch(memory, bytes) || !QueryPerformanceFrequency(&frequency)) goto finish;
    for (unsigned round = 0; round < rounds; ++round) {
        ULONG_PTR count = pages;
        if (!QueryPerformanceCounter(&start)) goto finish;
        for (unsigned i = 0; i < pages; i += 2)
            ((volatile unsigned char *)memory)[i * page] = (unsigned char)round;
        if (!QueryPerformanceCounter(&end)) goto finish;
        ticks += end.QuadPart - start.QuadPart;
        if (GetWriteWatch(WRITE_WATCH_FLAG_RESET, memory, bytes, dirty, &count, &width) ||
            width != page || count != pages / 2) goto finish;
        unsigned char seen[pages] = {0};
        for (ULONG_PTR i = 0; i < count; ++i) {
            uintptr_t offset = (uintptr_t)dirty[i] - (uintptr_t)memory;
            if (offset >= bytes || offset % (2 * page) || seen[offset / page] || memory[offset] != round)
                goto finish;
            seen[offset / page] = 1;
        }
        count = pages;
        if (GetWriteWatch(0, memory, bytes, dirty, &count, &width) || count) goto finish;
    }
    printf("4 KiB write watch passed (%.2f us per first write)\n",
           1e6 * ticks / frequency.QuadPart / (rounds * pages / 2));
    result = 0;
finish:
    VirtualFree(memory, 0, MEM_RELEASE);
    if (result) fprintf(stderr, "4 KiB write watch or reset failed\n");
    return result;
}

// A native ARM64 Wine can silently use its default x64 translator. Require
// evidence from the translated process before accepting a comparison.
static int check_translator(void) {
    const char *expected = getenv("PUFFIN_COMPARE_TRANSLATOR");
    if (!expected) return 0;
    char brand[49] = {0};
    if (__get_cpuid_max(0x80000000, NULL) >= 0x80000004) {
        for (unsigned i = 0; i < 3; i++) {
            unsigned reg[4];
            __cpuid(0x80000002 + i, reg[0], reg[1], reg[2], reg[3]);
            memcpy(brand + i * 16, reg, 16);
        }
    }
    const char *actual = GetModuleHandleW(L"libcrossarchitecture.dll") ? "crossarch" :
                         strstr(brand, "VirtualApple") ? "rosetta" : "unknown";
    printf("CPU translator: %s (%s)\n", actual, brand);
    if (strcmp(expected, actual)) {
        fprintf(stderr, "Requested %s but observed %s\n", expected, actual);
        return 1;
    }
    return check_write_watch();
}

int main(void) {
    if (check_translator()) return 1;
    if (check_cpu()) return 1;
    puts("Puffin: Windows x64 probe running");
    fflush(stdout);
    IDXGIFactory1 *factory;
    IDXGIAdapter1 *adapter;
    DXGI_ADAPTER_DESC1 desc;
    ID3D12Device *device;
    CHECK(CreateDXGIFactory1(&IID_IDXGIFactory1, (void **)&factory));
    CHECK(IDXGIFactory1_EnumAdapters1(factory, 0, &adapter));
    CHECK(IDXGIAdapter1_GetDesc1(adapter, &desc));
    printf("DXGI: %ls (vendor %04x)\n", desc.Description, desc.VendorId);
    CHECK(D3D12CreateDevice((IUnknown *)adapter, D3D_FEATURE_LEVEL_12_0, &IID_ID3D12Device, (void **)&device));
    puts("D3D12 device created (FL 12_0)");
    if (getenv("LARP_MACOS_MULLION")) {
        if (!GetModuleHandleW(L"winemetal.dll")) {
            fprintf(stderr, "Mullion requested but winemetal.dll is not loaded\n");
            return 1;
        }
        puts("Mullion: winemetal.dll loaded");
        D3D12_DESCRIPTOR_HEAP_DESC heap = {
            .Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            .NumDescriptors = 2097152, .Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE
        };
        ID3D12DescriptorHeap *wide;
        HRESULT hr = ID3D12Device_CreateDescriptorHeap(device, &heap, &IID_ID3D12DescriptorHeap, (void **)&wide);
        printf("Wide descriptor heap: 0x%08lx\n", (unsigned long)hr);
        if (SUCCEEDED(hr)) ID3D12DescriptorHeap_Release(wide);
    }
    D3D12_FEATURE_DATA_D3D12_OPTIONS5 options = {0};
    CHECK(ID3D12Device_CheckFeatureSupport(device, D3D12_FEATURE_D3D12_OPTIONS5, &options, sizeof(options)));
    printf("DXR tier: %u.%u\n", options.RaytracingTier / 10, options.RaytracingTier % 10);
    int result = check_features(device);
    result |= check_copy(device);
    ID3D12Device_Release(device);
    IDXGIAdapter1_Release(adapter);
    IDXGIFactory1_Release(factory);
    return result;
}
