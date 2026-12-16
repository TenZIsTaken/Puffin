#pragma once
#include "programs.hpp"

namespace direct_replay {
// Explicit per-object allocation requirements, independent of the process
// placement, driver reuse, and any residency or budget estimator.
struct Ledger {
    struct Counts {
        L logical = 0, allocation = 0;
        U objects = 0, copied = 0, calls = 0;
        L publishTicks = 0;
    };
    std::array<Counts, arms> cost{};
    L residentUnion = 0, uploads = 0, target = 0, linear = 0;
    L setup = 0;
    U descriptors = 0, step = 0, samplerStep = 0, rtvStep = 0;

    static L requirement(ID3D12Device* device, const D3D12_RESOURCE_DESC& desc) {
        const auto bytes = device->GetResourceAllocationInfo(0, 1, &desc).SizeInBytes;
        require(bytes && bytes <= (4ull << 30), "resource allocation query");
        return bytes;
    }
    void include(ID3D12Device* device, const Resource& object, L logical, U mask) {
        const L n = requirement(device, object->GetDesc());
        require(logical && logical <= n && mask && mask <= all, "bad allocation accounting");
        residentUnion += n;
        for (U arm = 0; arm < arms; ++arm) {
            if (!((1u << arm) & mask)) continue;
            cost[arm].objects++;
            cost[arm].logical += logical;
            cost[arm].allocation += n;
        }
    }
    void diagnostic(ID3D12Device* device, const Inputs& in) {
        // Mirror the frozen original::Target allocation dimensions.
        D3D12_RESOURCE_DESC d{};
        d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        d.Width = in.width;
        d.Height = in.height;
        d.DepthOrArraySize = d.MipLevels = 1;
        d.Format = DXGI_FORMAT_R10G10B10A2_UNORM;
        d.SampleDesc.Count = 1;
        d.Flags = static_cast<D3D12_RESOURCE_FLAGS>(in.flags);
        target = requirement(device, d);
        d.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        d.Width = L((4*in.width + 255u) & ~255u) * in.height;
        d.Height = 1;
        d.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        d.Format = DXGI_FORMAT_UNKNOWN;
        d.Flags = D3D12_RESOURCE_FLAG_NONE;
        linear = requirement(device, d);
    }
    void report(std::ostream& out) const {
        out << "{\"default_input_union\":" << residentUnion << ",\"retired_staging\":" << uploads
            << ",\"one_target\":" << target << ",\"one_seed_or_readback\":" << linear
            << ",\"visible_views\":" << nullSlot + 1 << ",\"shadow_views\":" << descriptors
            << ",\"view_stride\":" << step << ",\"sampler_stride\":" << samplerStep
            << ",\"rtv_stride\":" << rtvStep << ",\"setup_qpc\":" << setup << ",\"arms\":[";
        for (U arm = 0; arm < arms; ++arm) {
            const auto& c = cost[arm];
            out << (arm ? "," : "") << "{\"objects\":" << c.objects
                << ",\"input_bytes\":" << c.logical << ",\"default_inputs\":" << c.allocation
                << ",\"descriptor_copies\":" << c.copied << ",\"copy_calls\":" << c.calls
                << ",\"publish_qpc\":" << c.publishTicks << '}';
        }
        out << "]}";
    }
};

struct Immutable {
    using Heap = ComPtr<ID3D12DescriptorHeap>;
    static constexpr auto type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    Heap heap, samplers, shadow;
    std::vector<Resource> resident, staging;
    D3D12_VERTEX_BUFFER_VIEW ia{};
    D3D12_GPU_VIRTUAL_ADDRESS vertex{}, blocks{}, shifts{};
    U bias{};
    Ledger ledger;

    D3D12_CPU_DESCRIPTOR_HANDLE cpu(U slot, bool source = false) const {
        require(slot < (source ? ledger.descriptors : nullSlot + 1), "descriptor bounds");
        auto h = (source ? shadow : heap)->GetCPUDescriptorHandleForHeapStart();
        h.ptr += L(ledger.step)*slot;
        return h;
    }
    D3D12_GPU_DESCRIPTOR_HANDLE gpu(U slot) const {
        auto h = heap->GetGPUDescriptorHandleForHeapStart();
        h.ptr += L(ledger.step)*slot;
        return h;
    }
    void heaps(ID3D12Device* device, U count) {
        D3D12_DESCRIPTOR_HEAP_DESC desc{type, nullSlot+1, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
        success(device->CreateDescriptorHeap(&desc, IID_PPV_ARGS(&heap)), "visible heap");
        desc.Type = D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER;
        desc.NumDescriptors = 1;
        success(device->CreateDescriptorHeap(&desc, IID_PPV_ARGS(&samplers)), "sampler heap");
        desc.Type = type;
        desc.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_NONE;
        desc.NumDescriptors = count;
        success(device->CreateDescriptorHeap(&desc, IID_PPV_ARGS(&shadow)), "CPU publication heap");
        ledger.descriptors = count;
        ledger.step = device->GetDescriptorHandleIncrementSize(type);
        ledger.samplerStep = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER);
        ledger.rtvStep = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);
        require(ledger.step && ledger.samplerStep && ledger.rtvStep && gpu(0).ptr &&
                cpu(0).ptr && cpu(0, true).ptr, "descriptor increments");
    }
    Resource stage(ID3D12Device* device, DataView bytes) {
        auto r = original::buffer(device, bytes.size(), D3D12_HEAP_TYPE_UPLOAD);
        original::upload(r.Get(), bytes);
        staging.push_back(r);
        return r;
    }
    Resource allocate(ID3D12Device* device, L length, U mask) {
        auto r = original::buffer(device, length, D3D12_HEAP_TYPE_DEFAULT);
        require(r->GetGPUVirtualAddress() && !(r->GetGPUVirtualAddress() % 256), "buffer placement");
        ledger.include(device, r, length, mask);
        resident.push_back(r);
        return r;
    }
    Resource put(original::Device& context, DataView bytes, U mask) {
        auto src = stage(context.device.Get(), bytes);
        auto dst = allocate(context.device.Get(), bytes.size(), mask);
        context.list->CopyBufferRegion(dst.Get(), 0, src.Get(), 0, bytes.size());
        return dst;
    }
    void view(ID3D12Device* device, const Resource& r, U index, bool raw) const {
        const auto size = r->GetDesc().Width;
        const U unit = raw ? 4 : 16;
        require(size && size <= 0x7fff0000u && !(size%unit), "buffer view bounds");
        D3D12_SHADER_RESOURCE_VIEW_DESC d{};
        d.Format = raw ? DXGI_FORMAT_R32_TYPELESS : DXGI_FORMAT_R32G32B32A32_FLOAT;
        d.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
        d.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
        d.Buffer.NumElements = U(size / unit);
        d.Buffer.Flags = raw ? D3D12_BUFFER_SRV_FLAG_RAW : D3D12_BUFFER_SRV_FLAG_NONE;
        device->CreateShaderResourceView(r.Get(), &d, cpu(index, true));
    }

    Immutable(original::Device& context, const Inputs& in, const Projection& plan) : bias(plan.bias) {
        const L begin = qpc();
        auto* device = context.device.Get();
        auto* list = context.list.Get();
        ledger.diagnostic(device, in);
        heaps(device, U(in.slots.size()) + 5);
        Bytes positions(6*in.stride);
        for (U i=0; i<3; ++i)
            std::memcpy(positions.data()+(i+3)*in.stride, in.ia.data()+8*i, 8);
        ia = {put(context, positions, all)->GetGPUVirtualAddress(), U(positions.size()), in.stride};
        auto vsData = in.vs;
        vsData.resize(256);
        vertex = put(context, vsData, all)->GetGPUVirtualAddress();

        // Share the staging bytes. Preserve the exact title-relative FED
        // offsets in A/D. B and C use three 256-aligned CBVs in one buffer.
        Bytes constants(cbBytes);
        for (U i=0; i<3; ++i)
            std::memcpy(constants.data()+cbOffsets[i], in.constants[i].data(), constantLengths[i]);
        const auto shared = stage(device, constants);
        const auto base = allocate(device, in.fedBytes, 1);
        const auto block = allocate(device, cbBytes, nativeBoth);
        blocks = block->GetGPUVirtualAddress();
        list->CopyBufferRegion(block.Get(), 0, shared.Get(), 0, cbBytes);
        for (U i=0; i<3; ++i)
            list->CopyBufferRegion(base.Get(), in.table[i]<<4, shared.Get(), cbOffsets[i], constantLengths[i]);

        Bytes table(in.tableBytes), offsets(shiftBytes);
        for (U i=0; i<26; ++i) std::memcpy(table.data()+in.indices[i]*4, &in.table[i], 4);
        for (U i=0; i<3; ++i) std::memcpy(offsets.data()+in.table[i+3]*4, &in.shifts[i], 4);
        shifts = put(context, offsets, 1)->GetGPUVirtualAddress();
        view(device, put(context, table, 1), 0, true);
        view(device, base, 1, true);
        U next = 2;
        std::map<U,U> originalIndex, nativeIndex;
        for (const auto& [slot, item] : in.slots) {
            const U index = next++;
            originalIndex.emplace(slot, index);
            if (item.view[1] == 1) {
                const U mask = item.resource[3] ? originalBundle : all;
                view(device, put(context, item.parts.front(), mask), index, item.view[0] == 39);
            } else {
                auto t = original::texture(device, list, item, cpu(index, true));
                L payload = 0;
                for (const auto& bytes : item.parts) payload += bytes.size();
                ledger.include(device, t.data, payload, all);
                resident.push_back(t.data);
                staging.insert(staging.end(), t.staging.begin(), t.staging.end());
            }
            nativeIndex.emplace(slot, index);
        }
        // Native raw loads use byte offset zero. A shifted subview
        // cannot assume a 16-aligned FirstElement, so give it its own
        // aligned backing. Do not move bytes, shapes or biases in C.
        for (U i=0; i<3; ++i) {
            const U slot = in.table[3+i];
            if (!in.shifts[i] || nativeIndex.at(slot) != originalIndex.at(slot)) continue;
            nativeIndex.at(slot) = next;
            view(device, put(context, plan.suffix[i], 1u << direct), next++, true);
        }
        require(next <= ledger.descriptors, "shadow descriptors");
        // All source descriptors are CPU-only and immutable. Retain all
        // three publications, including the exact indexed VS read.
        const L originalStart = qpc();
        device->CopyDescriptorsSimple(1, cpu(0), cpu(0,true), type);
        device->CopyDescriptorsSimple(1, cpu(fed), cpu(1,true), type);
        for (const auto& [slot,index] : originalIndex)
            device->CopyDescriptorsSimple(1, cpu(slot), cpu(index,true), type);
        auto& a = ledger.cost[normal];
        a.publishTicks = qpc()-originalStart;
        a.copied = a.calls = 2+U(originalIndex.size());
        for (const U arm : {direct, bundle}) {
            const auto& map = arm == direct ? nativeIndex : originalIndex;
            auto& c = ledger.cost[arm];
            const L start = qpc();
            device->CopyDescriptorsSimple(1, cpu(in.vsSlot), cpu(map.at(in.vsSlot),true), type);
            std::array<D3D12_CPU_DESCRIPTOR_HANDLE,views> handles{};
            for (U i=0; i<views; ++i) handles[i] = cpu(map.at(in.table[i+3]), true);
            const auto dst = cpu(arm == direct ? nativeSlot : bundleSlot);
            device->CopyDescriptors(1, &dst, &views, views, handles.data(), nullptr, type);
            c.publishTicks = qpc()-start;
            c.copied = views+1;
            c.calls = 2;
        }
        for (const auto& src : staging) ledger.uploads += Ledger::requirement(device, src->GetDesc());
        context.run(); // buffers decay from COPY_DEST to COMMON at execution boundary
        staging.clear();
        ledger.setup = qpc()-begin;
    }

    void draw(ID3D12GraphicsCommandList* list, const Pipeline& p, const Inputs& in,
              U arm, U first) const {
        ID3D12DescriptorHeap* bound[] = {heap.Get(), samplers.Get()};
        list->SetDescriptorHeaps(2, bound);
        list->SetGraphicsRootSignature(p.root.Get());
        list->SetPipelineState(p.state.Get());
        list->SetGraphicsRoot32BitConstants(0, 4, in.vertex.data(), 0);
        list->SetGraphicsRootConstantBufferView(1, vertex);
        if (arm == normal) {
            list->SetGraphicsRoot32BitConstants(2, 12, in.pixel.data(), 0);
            list->SetGraphicsRootDescriptorTable(3, gpu(0));
            list->SetGraphicsRootShaderResourceView(4, shifts);
        } else {
            for (U i=0; i<3; ++i) list->SetGraphicsRootConstantBufferView(i+2, blocks+cbOffsets[i]);
            list->SetGraphicsRootDescriptorTable(5, gpu(arm == direct ? nativeSlot : bundleSlot));
            if (arm == bundle) list->SetGraphicsRoot32BitConstant(6, bias, 0);
        }
        list->OMSetBlendFactor(in.blend.data());
        list->OMSetStencilRef(in.stencil);
        list->IASetVertexBuffers(0, 1, &ia);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        list->DrawInstanced(3, 1, first, 0);
    }
};
} // namespace direct_replay
