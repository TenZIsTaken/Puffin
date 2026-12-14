// SPDX-License-Identifier: GPL-3.0-or-later
// Offscreen graphics control shared by the D3DMetal and Mullion tests.
// One draw per tile, one command list per frame, no swap chain or game data.
#define WIDL_C_INLINE_WRAPPERS
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <d3d12.h>
#include <d3dcompiler.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { WIDTH = 1280, HEIGHT = 720, GRID = 80, DRAWS = GRID * GRID, SLOTS = 3 };
#define FORMAT DXGI_FORMAT_R8G8B8A8_UNORM
#define CHECK(call) do { \
    HRESULT hr = (call); \
    if (FAILED(hr)) { \
        fprintf(stderr, "%s failed: 0x%08lx\n", #call, (unsigned long)hr); \
        exit(1); \
    } \
} while (0)

typedef struct {
    ID3D12Device *device;
    ID3D12CommandQueue *queue;
    ID3D12CommandAllocator *alloc[SLOTS];
    ID3D12GraphicsCommandList *list[SLOTS];
    ID3D12Fence *fence;
    UINT64 value;
    HANDLE event;
    ID3D12Resource *target;
    ID3D12Resource *vertices;
    D3D12_VERTEX_BUFFER_VIEW view;
    ID3D12DescriptorHeap *heap;
    D3D12_CPU_DESCRIPTOR_HANDLE rtv;
    ID3D12RootSignature *root;
    ID3D12PipelineState *pipeline;
} Probe;

// Top-left origin, 16 x 9 pixel tiles. TL TR BL, BL TR BR. The start vertex
// supplied to DrawInstanced selects the tile without any per-draw resources.
static const char shader[] =
    "struct V { float4 pos: SV_Position; float4 color: COLOR0; };\n"
    "static const uint2 corners[6] = {uint2(0,0), uint2(1,0), uint2(0,1),\n"
    "                                 uint2(0,1), uint2(1,0), uint2(1,1)};\n"
    "V vs(uint id: TEXCOORD0) {\n"
    "  uint tile = id / 6u, i = id % 6u;\n"
    "  uint x = tile % 80u, y = tile / 80u;\n"
    "  float2 xy = float2(uint2(x, y) + corners[i]) / 80.0f;\n"
    "  V v; v.pos = float4(2 * xy.x - 1, 1 - 2 * xy.y, 0, 1);\n"
    "  v.color = float4(x % 2u, y % 2u, 1, 1); return v;\n"
    "}\n"
    "float4 ps(V v): SV_Target { return v.color; }\n";

static ID3DBlob *compile(const char *entry, const char *model) {
    ID3DBlob *code = NULL, *messages = NULL;
    HRESULT result = D3DCompile(shader, sizeof(shader) - 1, NULL, NULL, NULL, entry, model,
                                D3DCOMPILE_OPTIMIZATION_LEVEL3, 0, &code, &messages);
    if (messages) {
        fwrite(messages->lpVtbl->GetBufferPointer(messages), 1, messages->lpVtbl->GetBufferSize(messages), stderr);
        messages->lpVtbl->Release(messages);
    }
    CHECK(result);
    return code;
}

static void setup(Probe *p) {
    ID3D12Device *d;
    CHECK(D3D12CreateDevice(NULL, D3D_FEATURE_LEVEL_12_0, &IID_ID3D12Device, (void **)&d));
    if ((getenv("LARP_MACOS_MULLION") != NULL) != (GetModuleHandleW(L"winemetal.dll") != NULL)) {
        fputs("The loaded Metal bridge does not match the requested D3D12 backend.\n", stderr);
        exit(1);
    }
    p->device = d;
    D3D12_COMMAND_QUEUE_DESC queue = {.Type = D3D12_COMMAND_LIST_TYPE_DIRECT};
    CHECK(ID3D12Device_CreateCommandQueue(d, &queue, &IID_ID3D12CommandQueue, (void **)&p->queue));
    CHECK(ID3D12Device_CreateFence(d, 0, 0, &IID_ID3D12Fence, (void **)&p->fence));
    p->event = CreateEventW(NULL, FALSE, FALSE, NULL);
    if (!p->event) {
        fprintf(stderr, "CreateEvent failed: %lu\n", GetLastError());
        exit(1);
    }
    for (int i = 0; i < SLOTS; ++i) {
        CHECK(ID3D12Device_CreateCommandAllocator(d, queue.Type, &IID_ID3D12CommandAllocator, (void **)&p->alloc[i]));
        CHECK(ID3D12Device_CreateCommandList(d, 0, queue.Type, p->alloc[i], NULL,
            &IID_ID3D12GraphicsCommandList, (void **)&p->list[i]));
        CHECK(ID3D12GraphicsCommandList_Close(p->list[i]));
    }

    D3D12_HEAP_PROPERTIES props = {.Type = D3D12_HEAP_TYPE_DEFAULT, .CreationNodeMask = 1, .VisibleNodeMask = 1};
    D3D12_RESOURCE_DESC rt = {
        .Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D, .Width = WIDTH, .Height = HEIGHT,
        .DepthOrArraySize = 1, .MipLevels = 1, .Format = FORMAT, .SampleDesc.Count = 1,
        .Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET};
    D3D12_CLEAR_VALUE black = {.Format = FORMAT, .Color = {0, 0, 0, 1}};
    CHECK(ID3D12Device_CreateCommittedResource(d, &props, 0, &rt, D3D12_RESOURCE_STATE_RENDER_TARGET,
        &black, &IID_ID3D12Resource, (void **)&p->target));
    D3D12_DESCRIPTOR_HEAP_DESC heap = {.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV, .NumDescriptors = 1};
    CHECK(ID3D12Device_CreateDescriptorHeap(d, &heap, &IID_ID3D12DescriptorHeap, (void **)&p->heap));
    p->rtv = ID3D12DescriptorHeap_GetCPUDescriptorHandleForHeapStart(p->heap);
    ID3D12Device_CreateRenderTargetView(d, p->target, NULL, p->rtv);

    D3D12_ROOT_SIGNATURE_DESC root = {.Flags = D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT};
    ID3DBlob *blob;
    CHECK(D3D12SerializeRootSignature(&root, D3D_ROOT_SIGNATURE_VERSION_1, &blob, NULL));
    CHECK(ID3D12Device_CreateRootSignature(d, 0, blob->lpVtbl->GetBufferPointer(blob),
        blob->lpVtbl->GetBufferSize(blob), &IID_ID3D12RootSignature, (void **)&p->root));
    blob->lpVtbl->Release(blob);
    ID3DBlob *vs = compile("vs", "vs_5_0"), *ps = compile("ps", "ps_5_0");
    D3D12_INPUT_ELEMENT_DESC id = {.SemanticName = "TEXCOORD", .Format = DXGI_FORMAT_R32_UINT,
                                  .InputSlotClass = D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA};
    D3D12_GRAPHICS_PIPELINE_STATE_DESC desc = {
        .pRootSignature = p->root,
        .InputLayout = {&id, 1},
        .VS = {vs->lpVtbl->GetBufferPointer(vs), vs->lpVtbl->GetBufferSize(vs)},
        .PS = {ps->lpVtbl->GetBufferPointer(ps), ps->lpVtbl->GetBufferSize(ps)},
        .SampleMask = ~0u, .SampleDesc.Count = 1,
        .PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        .NumRenderTargets = 1, .RTVFormats = {FORMAT},
        .RasterizerState = {.FillMode = D3D12_FILL_MODE_SOLID, .CullMode = D3D12_CULL_MODE_NONE,
            .DepthClipEnable = TRUE},
        .DepthStencilState.DepthFunc = D3D12_COMPARISON_FUNC_ALWAYS,
        .BlendState.RenderTarget[0] = {
            .SrcBlend = D3D12_BLEND_ONE, .DestBlend = D3D12_BLEND_ZERO, .BlendOp = D3D12_BLEND_OP_ADD,
            .SrcBlendAlpha = D3D12_BLEND_ONE, .DestBlendAlpha = D3D12_BLEND_ZERO,
            .BlendOpAlpha = D3D12_BLEND_OP_ADD, .LogicOp = D3D12_LOGIC_OP_NOOP,
            .RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL}};
    CHECK(ID3D12Device_CreateGraphicsPipelineState(d, &desc, &IID_ID3D12PipelineState, (void **)&p->pipeline));
    vs->lpVtbl->Release(vs);
    ps->lpVtbl->Release(ps);
}

static ID3D12GraphicsCommandList *begin(Probe *p, int slot) {
    CHECK(ID3D12CommandAllocator_Reset(p->alloc[slot]));
    CHECK(ID3D12GraphicsCommandList_Reset(p->list[slot], p->alloc[slot], NULL));
    return p->list[slot];
}

static void submit(Probe *p, ID3D12GraphicsCommandList *list) {
    CHECK(ID3D12GraphicsCommandList_Close(list));
    ID3D12CommandList *cmd = (ID3D12CommandList *)list;
    ID3D12CommandQueue_ExecuteCommandLists(p->queue, 1, &cmd);
}

// One fence per group, before any allocator in the group can be reused.
static void drain(Probe *p) {
    ++p->value;
    CHECK(ID3D12CommandQueue_Signal(p->queue, p->fence, p->value));
    DWORD status = WAIT_OBJECT_0;
    if (ID3D12Fence_GetCompletedValue(p->fence) < p->value) {
        CHECK(ID3D12Fence_SetEventOnCompletion(p->fence, p->value, p->event));
        status = WaitForSingleObject(p->event, 30000);
    }
    if (status != WAIT_OBJECT_0 || ID3D12Fence_GetCompletedValue(p->fence) != p->value) {
        fprintf(stderr, "Fence wait failed (wait=%lu, device=%#lx)\n", status,
                (unsigned long)ID3D12Device_GetDeviceRemovedReason(p->device));
        exit(1);
    }
}

// Both translation paths tested here reset SV_VertexID on every draw. Use an
// explicit attribute instead, with StartVertexLocation selecting six entries.
// Upload the immutable sequence to GPU memory once, outside all timings.
static void prepare_vertices(Probe *p) {
    const UINT bytes = DRAWS * 6 * sizeof(UINT32);
    D3D12_RESOURCE_DESC desc = {.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER, .Width = bytes,
        .Height = 1, .DepthOrArraySize = 1, .MipLevels = 1, .SampleDesc.Count = 1,
        .Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    D3D12_HEAP_PROPERTIES props = {.Type = D3D12_HEAP_TYPE_UPLOAD, .CreationNodeMask = 1, .VisibleNodeMask = 1};
    ID3D12Resource *upload;
    CHECK(ID3D12Device_CreateCommittedResource(p->device, &props, 0, &desc, D3D12_RESOURCE_STATE_GENERIC_READ,
        NULL, &IID_ID3D12Resource, (void **)&upload));
    UINT32 *ids;
    D3D12_RANGE empty = {0, 0};
    CHECK(ID3D12Resource_Map(upload, 0, &empty, (void **)&ids));
    for (UINT i = 0; i < DRAWS * 6; ++i) ids[i] = i;
    ID3D12Resource_Unmap(upload, 0, NULL);

    props.Type = D3D12_HEAP_TYPE_DEFAULT;
    CHECK(ID3D12Device_CreateCommittedResource(p->device, &props, 0, &desc, D3D12_RESOURCE_STATE_COPY_DEST,
        NULL, &IID_ID3D12Resource, (void **)&p->vertices));
    ID3D12GraphicsCommandList *list = begin(p, 0);
    ID3D12GraphicsCommandList_CopyBufferRegion(list, p->vertices, 0, upload, 0, bytes);
    D3D12_RESOURCE_BARRIER barrier = {.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        .Transition = {.pResource = p->vertices, .StateBefore = D3D12_RESOURCE_STATE_COPY_DEST,
                       .StateAfter = D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER}};
    ID3D12GraphicsCommandList_ResourceBarrier(list, 1, &barrier);
    submit(p, list);
    drain(p);
    ID3D12Resource_Release(upload);
    p->view.BufferLocation = ID3D12Resource_GetGPUVirtualAddress(p->vertices);
    p->view.SizeInBytes = bytes;
    p->view.StrideInBytes = sizeof(UINT32);
}

static void measure(Probe *p, const char *phase, int frames, int batch, int tilesPerDraw) {
    const float black[] = {0, 0, 0, 1};
    const D3D12_VIEWPORT viewport = {0, 0, WIDTH, HEIGHT, 0, 1};
    const D3D12_RECT rect = {0, 0, WIDTH, HEIGHT};
    LARGE_INTEGER freq;
    if (!QueryPerformanceFrequency(&freq) || !freq.QuadPart) exit(1);
    double wall = 0, enqueue = 0;
    for (int base = 0; base < frames; base += batch) {
        LARGE_INTEGER start, queued, done;
        int n = frames - base < batch ? frames - base : batch;
        QueryPerformanceCounter(&start);
        for (int i = 0; i < n; ++i) {
            ID3D12GraphicsCommandList *list = begin(p, i);
            ID3D12GraphicsCommandList_SetPipelineState(list, p->pipeline);
            ID3D12GraphicsCommandList_SetGraphicsRootSignature(list, p->root);
            ID3D12GraphicsCommandList_IASetPrimitiveTopology(list, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ID3D12GraphicsCommandList_IASetVertexBuffers(list, 0, 1, &p->view);
            ID3D12GraphicsCommandList_RSSetViewports(list, 1, &viewport);
            ID3D12GraphicsCommandList_RSSetScissorRects(list, 1, &rect);
            ID3D12GraphicsCommandList_OMSetRenderTargets(list, 1, &p->rtv, FALSE, NULL);
            ID3D12GraphicsCommandList_ClearRenderTargetView(list, p->rtv, black, 0, NULL);
            for (UINT tile = 0; tile < DRAWS; tile += tilesPerDraw)
                ID3D12GraphicsCommandList_DrawInstanced(list, 6 * tilesPerDraw, 1, tile * 6, 0);
            submit(p, list);
        }
        QueryPerformanceCounter(&queued);
        drain(p);
        QueryPerformanceCounter(&done);
        wall += done.QuadPart - start.QuadPart;
        enqueue += queued.QuadPart - start.QuadPart;
    }
    double scale = 1000.0 / freq.QuadPart / frames;
    printf("DRAW phase=%s frames=%d batch=%d draws=%d wall_ms=%.4f enqueue_ms=%.4f\n",
           phase, frames, batch, DRAWS / tilesPerDraw, wall * scale, enqueue * scale);
}

// Read the final completed target outside all measured intervals. WIDTH*4 is
// already a multiple of the required D3D12 texture row pitch alignment.
static int verify(Probe *p) {
    D3D12_HEAP_PROPERTIES props = {.Type = D3D12_HEAP_TYPE_READBACK, .CreationNodeMask = 1, .VisibleNodeMask = 1};
    D3D12_RESOURCE_DESC desc = {.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER, .Width = WIDTH * HEIGHT * 4,
        .Height = 1, .DepthOrArraySize = 1, .MipLevels = 1, .SampleDesc.Count = 1,
        .Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    ID3D12Resource *readback;
    CHECK(ID3D12Device_CreateCommittedResource(p->device, &props, 0, &desc, D3D12_RESOURCE_STATE_COPY_DEST,
        NULL, &IID_ID3D12Resource, (void **)&readback));
    ID3D12GraphicsCommandList *list = begin(p, 0);
    D3D12_RESOURCE_BARRIER barrier = {.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        .Transition = {.pResource = p->target, .StateBefore = D3D12_RESOURCE_STATE_RENDER_TARGET,
                       .StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE}};
    ID3D12GraphicsCommandList_ResourceBarrier(list, 1, &barrier);
    D3D12_TEXTURE_COPY_LOCATION src = {.pResource = p->target,
        .Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
    D3D12_TEXTURE_COPY_LOCATION dst = {.pResource = readback,
        .Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        .PlacedFootprint.Footprint = {.Format = FORMAT, .Width = WIDTH, .Height = HEIGHT, .Depth = 1,
                                     .RowPitch = WIDTH * 4}};
    ID3D12GraphicsCommandList_CopyTextureRegion(list, &dst, 0, 0, 0, &src, NULL);
    barrier.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_SOURCE;
    barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_RENDER_TARGET;
    ID3D12GraphicsCommandList_ResourceBarrier(list, 1, &barrier);
    submit(p, list);
    drain(p);
    unsigned char *data;
    CHECK(ID3D12Resource_Map(readback, 0, NULL, (void **)&data));
    int matched = 0;
    const int w = WIDTH / GRID, h = HEIGHT / GRID;
    for (int y = 0; y < GRID; ++y) {
        for (int x = 0; x < GRID; ++x) {
            const unsigned char expected[] = {255 * (x & 1), 255 * (y & 1), 255, 255};
            const unsigned char *got = data + 4 * ((y * h + h/2) * WIDTH + x * w + w/2);
            if (!memcmp(got, expected, 4)) ++matched;
            else if (matched == GRID * y + x)
                fprintf(stderr, "First mismatch tile=(%d,%d) RGBA=(%u,%u,%u,%u)\n",
                    x, y, got[0], got[1], got[2], got[3]);
        }
    }
    D3D12_RANGE empty = {0, 0};
    ID3D12Resource_Unmap(readback, 0, &empty);
    ID3D12Resource_Release(readback);
    printf("DRAW_RESULT centers=%d/%d\n", matched, DRAWS);
    return matched == DRAWS;
}

int main(void) {
    setbuf(stdout, NULL);
    Probe p = {0};
    setup(&p);
    prepare_vertices(&p);
    measure(&p, "warmup", 10, 1, 1);
    measure(&p, "serial", 60, 1, 1);
    measure(&p, "batched", 60, SLOTS, 1);
    int ok = verify(&p);
    // Same vertices and target in one draw to isolate submission cost.
    measure(&p, "merged", 60, SLOTS, DRAWS);
    ok &= verify(&p);
    for (int i = 0; i < SLOTS; ++i) {
        ID3D12GraphicsCommandList_Release(p.list[i]);
        ID3D12CommandAllocator_Release(p.alloc[i]);
    }
    ID3D12Fence_Release(p.fence);
    CloseHandle(p.event);
    ID3D12PipelineState_Release(p.pipeline);
    ID3D12RootSignature_Release(p.root);
    ID3D12Resource_Release(p.vertices);
    ID3D12Resource_Release(p.target);
    ID3D12DescriptorHeap_Release(p.heap);
    ID3D12CommandQueue_Release(p.queue);
    ID3D12Device_Release(p.device);
    return ok ? 0 : 3;
}
