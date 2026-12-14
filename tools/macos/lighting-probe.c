// Adapted from mathiash98/vodka-macos f1fa732 (GPL-3.0).
#define WIDL_C_INLINE_WRAPPERS
// D3DMetal can accept a cast list without advertising relaxed casting.
// Verify both the packed write and the sampled value on this exact device.
// Keep these cases in sync with ResourceDesc::packed_light.
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_2.h>
#include <stdio.h>
#include <stdlib.h>
#include <d3dcompiler.h>
#include <string.h>

#define CHECK(call)                                                                                            \
    do {                                                                                                       \
        HRESULT hr = (call);                                                                                   \
        if (FAILED(hr)) {                                                                                      \
            fprintf(stderr, "%s failed: 0x%08lx\n", #call, (unsigned long)hr);                                 \
            return 1;                                                                                          \
        }                                                                                                      \
    } while (0)

// Exercise the translated queue and wait for GPU completion before mapping.
enum shape { PLANE, TARGET_PLANE, MIP_CHAIN, VOLUME, CUBE };
static const char *shapes[] = {"2D", "2D + render target", "four mips", "volume", "cube"};

static int check_light(ID3D12Device *device, enum shape shape) {
    printf("Testing %s\n", shapes[shape]);
    const int width = shape == CUBE ? 8 : 32;
    const int slices = shape == CUBE ? 6 : shape == VOLUME ? 4 : 1;
    const int mip = shape == MIP_CHAIN ? 3 : 0;
    const int pixels = width * 8 * slices;
    const UINT size = pixels * 16;
    ID3D12CommandQueue *queue;
    ID3D12CommandAllocator *allocator;
    ID3D12GraphicsCommandList *list;
    ID3D12Fence *fence;
    ID3D12Resource *readback;
    D3D12_COMMAND_QUEUE_DESC desc = {.Type = D3D12_COMMAND_LIST_TYPE_DIRECT};
    CHECK(ID3D12Device_CreateCommandQueue(device, &desc, &IID_ID3D12CommandQueue, (void **)&queue));
    CHECK(ID3D12Device_CreateCommandAllocator(device, desc.Type, &IID_ID3D12CommandAllocator,
                                              (void **)&allocator));
    CHECK(ID3D12Device_CreateCommandList(device, 0, desc.Type, allocator, NULL, &IID_ID3D12GraphicsCommandList,
                                         (void **)&list));
    CHECK(ID3D12Device_CreateFence(device, 0, D3D12_FENCE_FLAG_NONE, &IID_ID3D12Fence, (void **)&fence));

    D3D12_RESOURCE_DESC buffer = {.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER,
                                  .Width = size,
                                  .Height = 1,
                                  .DepthOrArraySize = 1,
                                  .MipLevels = 1,
                                  .SampleDesc.Count = 1,
                                  .Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    D3D12_HEAP_PROPERTIES heap = {
        .Type = D3D12_HEAP_TYPE_READBACK, .CreationNodeMask = 1, .VisibleNodeMask = 1};
    CHECK(ID3D12Device_CreateCommittedResource(device, &heap, D3D12_HEAP_FLAG_NONE, &buffer,
                                               D3D12_RESOURCE_STATE_COPY_DEST, NULL, &IID_ID3D12Resource,
                                               (void **)&readback));
    ID3D12Resource *out;
    heap.Type = D3D12_HEAP_TYPE_DEFAULT;
    buffer.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    CHECK(ID3D12Device_CreateCommittedResource(device, &heap, 0, &buffer, D3D12_RESOURCE_STATE_COPY_DEST, NULL,
                                               &IID_ID3D12Resource, (void **)&out));
    ID3D12Device10 *d;
    CHECK(ID3D12Device_QueryInterface(device, &IID_ID3D12Device10, (void **)&d));
    D3D12_RESOURCE_DESC1 desc1 = {.Dimension = shape == VOLUME ? D3D12_RESOURCE_DIMENSION_TEXTURE3D
                                                               : D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                                  .Width = width << mip,
                                  .Height = 8 << mip,
                                  .DepthOrArraySize = slices,
                                  .MipLevels = mip + 1,
                                  .SampleDesc.Count = 1,
                                  .Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                                  .Format = DXGI_FORMAT_R32_UINT};

    if (shape == TARGET_PLANE)
        desc1.Flags |= D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
    ID3D12Resource *tex;
    DXGI_FORMAT format = DXGI_FORMAT_R9G9B9E5_SHAREDEXP;
    CHECK(ID3D12Device10_CreateCommittedResource3(d, &heap, 0, &desc1, D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS,
                                                  NULL, NULL, 1, &format, &IID_ID3D12Resource, (void **)&tex));
    D3D12_DESCRIPTOR_HEAP_DESC hd = {.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                                     .NumDescriptors = 2,
                                     .Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE};
    ID3D12DescriptorHeap *h;
    CHECK(ID3D12Device_CreateDescriptorHeap(device, &hd, &IID_ID3D12DescriptorHeap, (void **)&h));
    D3D12_CPU_DESCRIPTOR_HANDLE cpu = ID3D12DescriptorHeap_GetCPUDescriptorHandleForHeapStart(h);
    D3D12_GPU_DESCRIPTOR_HANDLE gpu = ID3D12DescriptorHeap_GetGPUDescriptorHandleForHeapStart(h);
    UINT step = ID3D12Device_GetDescriptorHandleIncrementSize(device, hd.Type);
    D3D12_UNORDERED_ACCESS_VIEW_DESC uav = {.Format = desc1.Format,
                                            .ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2D,
                                            .Texture2D.MipSlice = mip};
    if (shape == VOLUME) {
        uav.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE3D;
        uav.Texture3D.WSize = slices;
    } else if (shape == CUBE) {
        uav.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2DARRAY;
        uav.Texture2DArray.ArraySize = slices;
    }
    ID3D12Device_CreateUnorderedAccessView(device, tex, 0, &uav, cpu);
    cpu.ptr += step;
    D3D12_SHADER_RESOURCE_VIEW_DESC srv = {.Format = format,
                                           .ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D,
                                           .Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                                           .Texture2D.MipLevels = mip + 1};
    if (shape == VOLUME) {
        srv.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE3D;
        srv.Texture3D.MipLevels = 1;
    } else if (shape == CUBE) {
        srv.ViewDimension = D3D12_SRV_DIMENSION_TEXTURECUBE;
        srv.TextureCube.MipLevels = 1;
    }
    ID3D12Device_CreateShaderResourceView(device, tex, &srv, cpu);
    D3D12_DESCRIPTOR_RANGE ranges[2] = {
        {.RangeType = D3D12_DESCRIPTOR_RANGE_TYPE_UAV, .NumDescriptors = 1, .BaseShaderRegister = 1},
        {.RangeType = D3D12_DESCRIPTOR_RANGE_TYPE_SRV, .NumDescriptors = 1}};
    D3D12_ROOT_PARAMETER params[] = {
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV},
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE, .DescriptorTable = {1, ranges}},
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE, .DescriptorTable = {1, ranges + 1}}};
    D3D12_STATIC_SAMPLER_DESC samp = {.Filter = D3D12_FILTER_MIN_MAG_MIP_LINEAR,
                                      .AddressU = D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                                      .AddressV = D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                                      .AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                                      .ComparisonFunc = D3D12_COMPARISON_FUNC_ALWAYS,
                                      .MaxAnisotropy = 1,
                                      .MaxLOD = 4.f};
    D3D12_ROOT_SIGNATURE_DESC rs = {
        .NumStaticSamplers = 1, .pStaticSamplers = &samp, .NumParameters = 3, .pParameters = params};
    ID3DBlob *blob;
    ID3D12RootSignature *sig;
    CHECK(D3D12SerializeRootSignature(&rs, D3D_ROOT_SIGNATURE_VERSION_1, &blob, NULL));
    CHECK(ID3D12Device_CreateRootSignature(device, 0, blob->lpVtbl->GetBufferPointer(blob),
                                           blob->lpVtbl->GetBufferSize(blob), &IID_ID3D12RootSignature,
                                           (void **)&sig));
    ID3D12GraphicsCommandList_SetDescriptorHeaps(list, 1, &h);
    ID3D12GraphicsCommandList_SetComputeRootSignature(list, sig);
    ID3D12GraphicsCommandList_SetComputeRootUnorderedAccessView(list, 0,
                                                                ID3D12Resource_GetGPUVirtualAddress(out));
    ID3D12GraphicsCommandList_SetComputeRootDescriptorTable(list, 1, gpu);
    gpu.ptr += step;
    ID3D12GraphicsCommandList_SetComputeRootDescriptorTable(list, 2, gpu);
    D3D12_RESOURCE_BARRIER b = {.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION};
    b.Transition.pResource = out;
    b.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_DEST;
    b.Transition.StateAfter = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    ID3D12GraphicsCommandList_ResourceBarrier(list, 1, &b);
    // Sample texel centers, including each cube face and volume slice.
    // Vary the green channel across slices so a repeated slice fails.
    const char *shader =
        "#if CUBE\n"
        "RWTexture2DArray<uint> light:register(u1); TextureCube<float4> src:register(t0);"
        "float3 coords(uint3 t){float2 p=(t.xy+0.5)/4-1;"
        "float3 directions[6]={float3(1,-p.y,-p.x),float3(-1,-p.y,p.x),"
        "float3(p.x,1,p.y),float3(p.x,-1,-p.y),float3(p.x,-p.y,1),float3(-p.x,-p.y,-1)};"
        "return directions[t.z];}\n"
        "#define IDX t\n#define W 8\n"
        "#elif VOLUME\n"
        "RWTexture3D<uint> light:register(u1); Texture3D<float4> src:register(t0);"
        "float3 coords(uint3 t){return (t+0.5)/float3(32,8,4);}\n"
        "#define IDX t\n#define W 32\n"
        "#else\n"
        "RWTexture2D<uint> light:register(u1); Texture2D<float4> src:register(t0);"
        "float2 coords(uint3 t){return (t.xy+0.5)/float2(32,8);}\n"
        "#define IDX t.xy\n#define W 32\n#endif\n"
        "SamplerState smp:register(s0); RWByteAddressBuffer dst:register(u0);"
        "uint indexOf(uint3 t){return t.x+W*(t.y+8*t.z);}"
        "[numthreads(8,8,1)] void writeLight(uint3 t:SV_DispatchThreadID){uint i=indexOf(t)&255;"
        "light[IDX]=i|((i+1+t.z)<<9)|((511-i)<<18)|((i%32)<<27);}"
        "[numthreads(8,8,1)] void sampleLight(uint3 t:SV_DispatchThreadID){"
        "dst.Store4(indexOf(t)*16,asuint(src.SampleLevel(smp,coords(t),LEVEL)));}";
    const D3D_SHADER_MACRO defines[] = {{"CUBE", shape == CUBE ? "1" : "0"},
                                        {"VOLUME", shape == VOLUME ? "1" : "0"},
                                        {"LEVEL", mip ? "3" : "0"}, {NULL, NULL}};
    ID3D12PipelineState *pso[2];
    for (int i = 0; i < 2; i++) {
        ID3DBlob *code;
        CHECK(D3DCompile(shader, strlen(shader), NULL, defines, NULL, i ? "sampleLight" : "writeLight",
                         "cs_5_1", 0, 0, &code, NULL));
        D3D12_COMPUTE_PIPELINE_STATE_DESC pd = {
            .pRootSignature = sig,
            .CS = {code->lpVtbl->GetBufferPointer(code), code->lpVtbl->GetBufferSize(code)}};
        CHECK(ID3D12Device_CreateComputePipelineState(device, &pd, &IID_ID3D12PipelineState, (void **)&pso[i]));
        code->lpVtbl->Release(code);
        ID3D12GraphicsCommandList_SetPipelineState(list, pso[i]);
        ID3D12GraphicsCommandList_Dispatch(list, width / 8, 1, slices);
        b.Transition.pResource = i ? out : tex;
        b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        b.Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        b.Transition.StateAfter =
            i ? D3D12_RESOURCE_STATE_COPY_SOURCE : D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        ID3D12GraphicsCommandList_ResourceBarrier(list, 1, &b);
    }
    ID3D12GraphicsCommandList_CopyBufferRegion(list, readback, 0, out, 0, size);
    CHECK(ID3D12GraphicsCommandList_Close(list));
    ID3D12CommandList *cmd = (ID3D12CommandList *)list;
    ID3D12CommandQueue_ExecuteCommandLists(queue, 1, &cmd);
    CHECK(ID3D12CommandQueue_Signal(queue, fence, 1));
    ULONGLONG now = GetTickCount64();
    while (ID3D12Fence_GetCompletedValue(fence) == 0 && GetTickCount64() - now < 5000)
        Sleep(1);
    if (ID3D12Fence_GetCompletedValue(fence) != 1) {
        fputs("Fence failed or timed out\n", stderr);
        return 2;
    }
    float *ptr;
    CHECK(ID3D12Resource_Map(readback, 0, NULL, (void **)&ptr));
    for (int pixel = 0; pixel < pixels; pixel++) {
        int i = pixel & 255;
        float scale = (1u << (i % 32)) / 16777216.f;
        float wanted[4] = {i * scale, (i + 1 + pixel / (width * 8)) * scale, (511 - i) * scale, 1};
        float *got = ptr + 4 * pixel;
        if (memcmp(got, wanted, 16)) {
            printf("failed pixel=%d got %g %g %g %g\n", pixel, got[0], got[1], got[2], got[3]);
            return 3;
        }
    }
    D3D12_RANGE empty = {0, 0};
    ID3D12Resource_Unmap(readback, 0, &empty);
    ID3D12GraphicsCommandList_Release(list);
    ID3D12CommandAllocator_Release(allocator);
    ID3D12CommandQueue_Release(queue);
    ID3D12Fence_Release(fence);
    ID3D12PipelineState_Release(pso[0]);
    ID3D12PipelineState_Release(pso[1]);
    ID3D12RootSignature_Release(sig);
    blob->lpVtbl->Release(blob);
    ID3D12DescriptorHeap_Release(h);
    ID3D12Resource_Release(readback);
    ID3D12Resource_Release(out);
    ID3D12Resource_Release(tex);
    ID3D12Device10_Release(d);
    printf("Lighting views: %d sampled pixels matched (%s)\n", pixels, shapes[shape]);
    return 0;
}
int main(void) {
    ID3D12Device *d;
    CHECK(D3D12CreateDevice(NULL, D3D_FEATURE_LEVEL_12_0, &IID_ID3D12Device, (void **)&d));
    D3D12_FEATURE_DATA_D3D12_OPTIONS12 caps = {0};
    HRESULT hr = ID3D12Device_CheckFeatureSupport(d, D3D12_FEATURE_D3D12_OPTIONS12, &caps, sizeof caps);
    printf("options12 hr=0x%08lx relaxed=%d enhanced=%d\n", (long)hr, caps.RelaxedFormatCastingSupported,
           caps.EnhancedBarriersSupported);
    const char *mode = getenv("LARP_MACOS_LIGHTING_VIEWS");
    if (check_light(d, PLANE) || check_light(d, TARGET_PLANE))
        return 1;
    if (mode && !strcmp(mode, "extended") &&
        (check_light(d, MIP_CHAIN) || check_light(d, VOLUME) || check_light(d, CUBE)))
        return 1;
    ID3D12Device_Release(d);
    puts("Packed lighting passed");
    return 0;
}
