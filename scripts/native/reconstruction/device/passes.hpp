#pragma once
// Independent, single-in-flight recorder for the fixed synthetic profile.
// Caller supplies pinned binaries, a DIRECT list and the actual RR evaluator.
// Caller owns submission, successful completion and temporal continuity.
// Never destroy the recorder while a submission might still be executing.
#include "programs.hpp"
#include "../sequence.hpp"
#include <array>
#include <iterator>
#include <sstream>
#include <type_traits>
#include <utility>
#include <vector>

namespace rrseq {

// Valid during evaluate only. All inputs are NON_PIXEL_SHADER_RESOURCE.
// Output is the distinct 2560x1440 UNORDERED_ACCESS scratch, never the
// sharpened target. The callback must return those exact states, stay on
// the same open list, keep inputs read-only and report evaluation success.
struct Bindings {
    ID3D12Resource *color, *depth, *motion;
    ID3D12Resource *diffuse, *specular, *normals, *hit, *mask;
    ID3D12Resource* output;
};

class Passes {
    using List = ID3D12GraphicsCommandList;
    using Code = device_detail::Code;
    template<class T> using Ptr = Microsoft::WRL::ComPtr<T>;
    using Resource = Ptr<ID3D12Resource>;
    using State = D3D12_RESOURCE_STATES;
    enum Id : UINT {
        Albedo, Normal, F0, HalfHit, Color, Depth, Motion,
        Diffuse, Specular, Normals, Hit, Mask, Scratch, Final, Count
    };
    static constexpr auto srv = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    static constexpr auto uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    static constexpr auto dest = D3D12_RESOURCE_STATE_COPY_DEST;
    static constexpr auto source = D3D12_RESOURCE_STATE_COPY_SOURCE;
    static constexpr auto pool = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    static constexpr UINT descriptors = 13;
    static void require(bool test, const char* why) { device_detail::require(test, why); }
    static void check(HRESULT hr, const char* call) { device_detail::check(hr, call); }

public:
    // Tight, top-down, little-endian. Order is guide u0..u4, RR, then RCAS.
    using Outputs = std::array<std::vector<std::uint8_t>, 7>;

    struct Plane {
        const char* name;
        UINT width, height, pixel_bytes;
        DXGI_FORMAT format, view;
        UINT row_pitch{};
        UINT64 bytes{}, allocation{};
    };
    struct Info {
        bool native_dxil{};
        UINT descriptor_count{}, descriptor_increment{};
        UINT64 image_bytes{}, image_allocation{};
        UINT64 upload_bytes{}, upload_allocation{}, readback_bytes{}, readback_allocation{};
        std::array<Plane, Count> planes{};
    };
    const Info& info() const { return report; }

    Passes(ID3D12Device* device, Code guide_code, Code rcas_code) : gpu(device) {
        require(device && device->GetNodeCount() == 1, "single node device required");
        report.native_dxil = device_detail::inspect(guide_code, true);
        require(device_detail::inspect(rcas_code, false) == report.native_dxil, "mixed shader families");
        D3D12_FEATURE_DATA_D3D12_OPTIONS1 wave{};
        check(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1, &wave, sizeof(wave)), "wave support");
        require(wave.WaveOps && wave.WaveLaneCountMin == 32 && wave.WaveLaneCountMax == 32, "Wave32 required");
        conversion.create(device, guide_code, true);
        filter.create(device, rcas_code, false);
        allocate();
        descriptors_for_passes();
    }
    Passes(const Passes&) = delete;
    Passes& operator=(const Passes&) = delete;

    // Outside measurement. validate regenerates the actual synthetic input.
    // Separately validate the complete clip before using either frame.
    void prepare(const Frame& frame) {
        require(phase == Phase::idle, "unretired sequence frame");
        rrseq::validate(frame);
        require(frame.guide[0] == 1712 && frame.guide[1] == 960 && frame.guide[3] == 1 &&
                frame.guide[15] == 15 && frame.sharpen == std::array<UINT,4>{2560,1440,0x3e4ccccd,0},
                "unsupported sequence profile");
        const Code inputs[] = {frame.albedo, frame.normal, frame.specular, frame.hit,
                               frame.color, frame.depth, frame.motion};
        static_assert(std::size(inputs) == Diffuse);
        for (UINT i = 0; i < Diffuse; ++i)
            require(inputs[i].size() == report.planes[i].bytes, "input plane extent");
        hit_reference = frame.hit;
        guide_words = frame.guide;
        sharpen_words = frame.sharpen;
        void* data{};
        const D3D12_RANGE none{};
        check(staging->Map(0, &none, &data), "frame upload map");
        auto* bytes = static_cast<std::uint8_t*>(data);
        for (UINT i = 0; i < Diffuse; ++i) {
            const auto& plane = report.planes[i];
            const auto row = plane.width * plane.pixel_bytes;
            auto* to = bytes + footprints[i].Offset;
            for (UINT y = 0; y < plane.height; ++y)
                std::memcpy(to + y * plane.row_pitch, inputs[i].data() + y * row, row);
        }
        // All outputs share one immutable source footprint region. Its bytes
        // encode half NaNs and out-of-range UNORM masks. Never seed a plane
        // from a previous evaluation or a captured intermediate.
        if (!retired)
            std::memset(bytes + sentinel, 0xff, std::size_t(report.upload_bytes - sentinel));
        const D3D12_RANGE writes{0, std::size_t(retired ? sentinel : report.upload_bytes)};
        staging->Unmap(0, &writes);
        phase = Phase::prepared;
    }

    void upload(List* list) {
        require(phase == Phase::prepared && list && list->GetType() == D3D12_COMMAND_LIST_TYPE_DIRECT,
                "expected prepared frame on a direct list");
        same_device(list);
        recording = list;
        if (retired) batch(0, Count, [](UINT) { return dest; });
        for (UINT i = 0; i < Count; ++i) {
            require(states[i] == dest, "upload destination state");
            auto fp = footprints[i];
            if (i >= Diffuse) fp.Offset = sentinel;
            auto from = placed(staging.Get(), fp);
            auto to = texel(i);
            list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
        }
        batch(0, Count, rest);
        phase = Phase::uploaded;
    }

    void guide(List* list) {
        expect(list, Phase::uploaded);
        batch(Diffuse, Scratch, [](UINT) { return uav; });
        conversion.dispatch(list, heap.Get(), guide_table, guide_words, 214, 120);
        batch(Diffuse, Scratch, rest);
        phase = Phase::converted;
    }

    template<class Evaluate>
    void evaluate(List* list, Evaluate&& callback) {
        static_assert(std::is_same_v<std::invoke_result_t<Evaluate, const Bindings&>, bool>,
                      "Convert the actual NGX success result to bool explicitly");
        expect(list, Phase::converted);
        const Bindings b{at(Color), at(Depth), at(Motion), at(Diffuse), at(Specular),
                         at(Normals), at(Hit), at(Mask), at(Scratch)};
        // A rejected/throwing callback cannot be retried or turned into an
        // apparently valid downstream dispatch on a stale scratch image.
        phase = Phase::aborted;
        require(std::forward<Evaluate>(callback)(b), "RR evaluation failed");
        phase = Phase::evaluated;
    }

    template<class Mark> void sharpen(List* list, Mark after_rr) {
        expect(list, Phase::evaluated);
        batch(Scratch, Final, [](UINT) { return srv; });
        // Include the RR output's UAV -> SRV dependency in reconstruction.
        // Do not introduce an additional global drain between stages.
        after_rr();
        filter.dispatch(list, heap.Get(), sharpen_table, sharpen_words, 320, 180);
        batch(Scratch, Final, rest);
        phase = Phase::filtered;
    }

    void sharpen(List* list) { sharpen(list, [] {}); }

    // Account for the dependency on final UAV writes before the last mark.
    // Readbacks start after that mark and cannot overlap the next frame.
    template<class Mark> void checkpoint(List* list, Mark after_writes) {
        expect(list, Phase::filtered);
        batch(Diffuse, Count, [](UINT) { return source; });
        after_writes();
        for (UINT i = Diffuse; i < Count; ++i) {
            auto from = texel(i);
            auto to = placed(readback.Get(), footprints[i]);
            list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
        }
        batch(Diffuse, Count, rest);
        phase = Phase::copied;
    }
    void checkpoint(List* list) { checkpoint(list, [] {}); }

    // Caller must signal this fence on the submission queue *after* the
    // recorded list. A fence value alone cannot prove that ordering.
    Outputs finish(ID3D12Fence* fence, UINT64 value) {
        require(phase == Phase::copied && fence && value > retired && value != UINT64_MAX &&
                (!timeline || timeline.Get() == fence), "unrelated or stale completion");
        same_device(fence);
        const auto completed = fence->GetCompletedValue();
        require(completed != UINT64_MAX && completed >= value, "frame is still in flight or device lost");
        check(gpu->GetDeviceRemovedReason(), "RR completion");
        phase = Phase::aborted;
        timeline = fence;
        retired = value;
        recording.Reset();
        Outputs planes;
        for (UINT i = Diffuse; i < Count; ++i)
            planes[i-Diffuse].resize(std::size_t(report.planes[i].bytes));
        const D3D12_RANGE range{0, std::size_t(report.readback_bytes)}, none{};
        void* ptr{};
        check(readback->Map(0, &range, &ptr), "frame readback map");
        for (UINT i = Diffuse; i < Count; ++i) {
            const auto& plane = report.planes[i];
            const auto* from = static_cast<const std::uint8_t*>(ptr) + footprints[i].Offset;
            const auto row = plane.width * plane.pixel_bytes;
            for (UINT y = 0; y < plane.height; ++y)
                std::memcpy(planes[i-Diffuse].data() + y*row, from + y*plane.row_pitch, row);
        }
        readback->Unmap(0, &none);
        validate_outputs(planes);
        phase = Phase::idle;
        return planes;
    }

private:
    enum class Phase { idle, prepared, uploaded, converted, evaluated, filtered, copied, aborted };
    Phase phase = Phase::idle;
    Info report;
    Ptr<ID3D12Device> gpu;
    Ptr<ID3D12DescriptorHeap> heap;
    Ptr<List> recording;
    Ptr<ID3D12Fence> timeline;
    UINT64 retired = 0, sentinel = 0;
    Resource images[Count], staging, readback;
    State states[Count]{};
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprints[Count]{};
    D3D12_GPU_DESCRIPTOR_HANDLE guide_table{}, sharpen_table{};
    device_detail::Kernel conversion, filter;
    std::array<UINT, 16> guide_words{};
    std::array<UINT, 4> sharpen_words{};
    std::vector<std::uint8_t> hit_reference;

    static State rest(UINT i) { return i < Scratch ? srv : uav; }
    ID3D12Resource* at(UINT i) const { return images[i].Get(); }

    void expect(List* list, Phase wanted) const {
        require(list && list == recording.Get() && phase == wanted, "wrong frame phase or list");
        for (UINT i = 0; i < Count; ++i) require(states[i] == rest(i), "unexpected image state");
    }
    void same_device(ID3D12DeviceChild* child) const {
        Ptr<ID3D12Device> owner;
        check(child->GetDevice(IID_PPV_ARGS(&owner)), "object device");
        require(owner.Get() == gpu.Get(), "different sequence device");
    }

    template<class Destination>
    void batch(UINT first, UINT end, Destination after) {
        D3D12_RESOURCE_BARRIER barriers[Count]{};
        for (UINT i = first; i < end; ++i) {
            const auto next = after(i);
            require(states[i] != next, "duplicate sequence transition");
            auto& b = barriers[i-first];
            b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
            b.Transition = {at(i), 0, states[i], next};
            states[i] = next;
        }
        recording->ResourceBarrier(end-first, barriers);
    }

    D3D12_TEXTURE_COPY_LOCATION texel(UINT i) const {
        D3D12_TEXTURE_COPY_LOCATION location{};
        location.pResource = at(i);
        location.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        return location;
    }
    static D3D12_TEXTURE_COPY_LOCATION placed(ID3D12Resource* buffer,
                                              D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp) {
        D3D12_TEXTURE_COPY_LOCATION location{};
        location.pResource = buffer;
        location.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        location.PlacedFootprint = fp;
        return location;
    }

    Resource commit(const D3D12_RESOURCE_DESC& desc, D3D12_HEAP_TYPE type, State state, UINT64& allocation) {
        D3D12_HEAP_PROPERTIES props{};
        props.Type = type;
        props.CreationNodeMask = props.VisibleNodeMask = 1;
        const auto bytes = gpu->GetResourceAllocationInfo(0, 1, &desc).SizeInBytes;
        require(bytes && bytes <= (256u << 20), "resource allocation bounds");
        allocation = bytes;
        Resource resource;
        check(gpu->CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, nullptr,
                                           IID_PPV_ARGS(&resource)), "sequence allocation");
        return resource;
    }
    Resource buffer(UINT64 bytes, D3D12_HEAP_TYPE type, UINT64& allocation) {
        D3D12_RESOURCE_DESC d{};
        d.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        d.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        d.Width = bytes;
        d.Height = d.SampleDesc.Count = 1;
        d.DepthOrArraySize = d.MipLevels = 1;
        return commit(d, type, type == D3D12_HEAP_TYPE_UPLOAD ? D3D12_RESOURCE_STATE_GENERIC_READ : dest,
                      allocation);
    }

    void allocate() {
        constexpr auto rgba8 = DXGI_FORMAT_R8G8B8A8_UNORM;
        constexpr auto rgba16 = DXGI_FORMAT_R16G16B16A16_FLOAT;
        constexpr auto half = DXGI_FORMAT_R16_FLOAT;
        report.planes = {{
            {"albedo", 1712,960,4, DXGI_FORMAT_R8G8B8A8_TYPELESS,DXGI_FORMAT_R8G8B8A8_UNORM_SRGB},
            {"normal_gloss", 1712,960,4, rgba8,rgba8}, {"f0", 1712,960,4, rgba8,rgba8},
            {"half_hit", 856,480,2, half,half}, {"color", 1712,960,8, rgba16,rgba16},
            {"depth", 1712,960,4, DXGI_FORMAT_R32_FLOAT,DXGI_FORMAT_R32_FLOAT},
            {"motion", 1712,960,4, DXGI_FORMAT_R16G16_FLOAT,DXGI_FORMAT_R16G16_FLOAT},
            {"diffuse", 1712,960,8, rgba16,rgba16}, {"specular", 1712,960,8, rgba16,rgba16},
            {"normals", 1712,960,8, rgba16,rgba16}, {"hit", 1712,960,2, half,half},
            {"mask", 1712,960,1, DXGI_FORMAT_R8_UNORM,DXGI_FORMAT_R8_UNORM},
            {"rr", 2560,1440,8, rgba16,rgba16}, {"rcas", 2560,1440,8, rgba16,rgba16}
        }};
        UINT64 poison_bytes = 0;
        for (UINT i = 0; i < Count; ++i) {
            auto& p = report.planes[i];
            D3D12_RESOURCE_DESC d{};
            d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
            d.Width = p.width;
            d.Height = p.height;
            d.DepthOrArraySize = d.MipLevels = 1;
            d.SampleDesc.Count = 1;
            d.Format = p.format;
            if (i >= Diffuse) d.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
            D3D12_FEATURE_DATA_FORMAT_SUPPORT f{};
            f.Format = p.view;
            check(gpu->CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, &f, sizeof(f)), "view support");
            require((f.Support1 & D3D12_FORMAT_SUPPORT1_TEXTURE2D) &&
                    (f.Support1 & D3D12_FORMAT_SUPPORT1_SHADER_LOAD) &&
                    (i < Diffuse || (f.Support2 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE)), "missing view capability");
            images[i] = commit(d, D3D12_HEAP_TYPE_DEFAULT, dest, p.allocation);
            states[i] = dest;
            for (UINT j = 0; j < i; ++j) require(at(j) != at(i), "aliased sequence images");
            auto& fp = footprints[i];
            auto& cursor = i < Diffuse ? sentinel : report.readback_bytes;
            UINT rows{};
            UINT64 row_bytes{}, required{};
            gpu->GetCopyableFootprints(&d, 0, 1, cursor, &fp, &rows, &row_bytes, &required);
            p.row_pitch = fp.Footprint.RowPitch;
            const UINT64 size = UINT64(p.row_pitch) * rows;
            require(fp.Offset == cursor && cursor % D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT == 0 &&
                    fp.Footprint.Format == p.format && fp.Footprint.Width == p.width &&
                    fp.Footprint.Height == p.height && fp.Footprint.Depth == 1 &&
                    rows == p.height && row_bytes == p.width*p.pixel_bytes &&
                    p.row_pitch >= row_bytes && p.row_pitch % D3D12_TEXTURE_DATA_PITCH_ALIGNMENT == 0 &&
                    size % D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT == 0 && required != UINT64_MAX,
                    "unexpected sequence footprint");
            p.bytes = rows * row_bytes;
            report.image_bytes += p.bytes;
            report.image_allocation += p.allocation;
            cursor += size;
            if (i >= Diffuse && size > poison_bytes) poison_bytes = size;
        }
        report.upload_bytes = sentinel + poison_bytes;
        require(report.image_bytes == 150'197'760 && report.readback_bytes >= 103'357'440,
                "unexpected sequence size");
        staging = buffer(report.upload_bytes, D3D12_HEAP_TYPE_UPLOAD, report.upload_allocation);
        readback = buffer(report.readback_bytes, D3D12_HEAP_TYPE_READBACK, report.readback_allocation);
    }

    void descriptors_for_passes() {
        const D3D12_DESCRIPTOR_HEAP_DESC desc{pool, descriptors, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
        check(gpu->CreateDescriptorHeap(&desc, IID_PPV_ARGS(&heap)), "sequence view heap");
        report.descriptor_count = descriptors;
        const auto step = gpu->GetDescriptorHandleIncrementSize(pool);
        require(step != 0, "descriptor increment");
        report.descriptor_increment = step;
        auto base = heap->GetCPUDescriptorHandleForHeapStart();
        auto slot = [=](UINT i) { return D3D12_CPU_DESCRIPTOR_HANDLE{base.ptr + i * step}; };
        auto read = [&](UINT i, UINT j) {
            D3D12_SHADER_RESOURCE_VIEW_DESC v{};
            v.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
            v.Format = report.planes[i].view;
            v.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            v.Texture2D.MipLevels = 1;
            gpu->CreateShaderResourceView(at(i), &v, slot(j));
        };
        auto write = [&](UINT i, UINT j) {
            D3D12_UNORDERED_ACCESS_VIEW_DESC v{};
            v.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2D;
            v.Format = report.planes[i].view;
            gpu->CreateUnorderedAccessView(at(i), nullptr, &v, slot(j));
        };
        constexpr UINT input[] = {Albedo, Normal, Normal, F0, HalfHit, Color};
        for (UINT i = 0; i < 6; ++i) read(input[i], i);
        for (UINT i = 0; i < 5; ++i) write(Diffuse + i, 6 + i);
        read(Scratch, 11);
        write(Final, 12);
        guide_table = heap->GetGPUDescriptorHandleForHeapStart();
        sharpen_table = {guide_table.ptr + 11 * step};
    }

    void validate_outputs(const Outputs& output) const {
        // Keep separate channel counts, including the RR and RCAS alpha lanes.
        std::ostringstream errors;
        bool mismatch = false;
        for (UINT i = Diffuse; i < Count; ++i) {
            const auto& bytes = output[i-Diffuse];
            UINT invalid[4]{}, remap = 0;
            if (i == Mask) {
                for (const auto value : bytes) invalid[0] += UINT(value > 217);
            } else {
                const UINT channels = i == Hit ? 1u : 4u;
                for (std::size_t j = 0; j < bytes.size(); j += 2)
                    invalid[(j/2) % channels] += UINT((bytes[j+1] & 0x7c) == 0x7c);
                if (i == Hit) {
                    for (UINT y = 0; y < 960; ++y) for (UINT x = 0; x < 1712; ++x) {
                        const UINT a = 2*(y*1712 + x), b = 2*((y/2)*856 + x/2);
                        remap += UINT(bytes[a] != hit_reference[b] || bytes[a+1] != hit_reference[b+1]);
                    }
                }
            }
            if (invalid[0] || invalid[1] || invalid[2] || invalid[3] || remap) {
                mismatch = true;
                errors << " " << report.planes[i].name << " invalid=" << invalid[0] << "," << invalid[1]
                       << "," << invalid[2] << "," << invalid[3] << " hit_mismatch=" << remap;
            }
        }
        UINT alpha = 0;
        const auto& scratch = output[Scratch-Diffuse];
        const auto& final_image = output[Final-Diffuse];
        for (std::size_t j = 6; j < scratch.size(); j += 8)
            alpha += UINT(scratch[j] != final_image[j] || scratch[j+1] != final_image[j+1]);
        if (alpha) errors << " RCAS alpha mismatch=" << alpha;
        if (mismatch || alpha) throw std::runtime_error("invalid sequence output" + errors.str());
    }
};
} // namespace rrseq
