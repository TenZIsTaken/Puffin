#pragma once
#include "resources.hpp"

namespace direct_replay {
using Pipelines = std::array<Pipeline, arms>;

// One queue for the bracketed blocks. The input queue has already
// completed its setup, all warmup and exact preflight when this starts.
// Each slot receives a fresh target seed and a full independent readback.
struct Timed {
    static constexpr U slots = 4, stamps = 2*slots;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> commands;
    ComPtr<ID3D12Fence> fence;
    ComPtr<ID3D12QueryHeap> timers;
    std::unique_ptr<void, decltype(&CloseHandle)> event{nullptr, CloseHandle};
    Resource readback;
    std::array<std::unique_ptr<original::Target>, slots> targets;
    L gpuHz = 0, previous = 0;
    ID3D12Device* device;

    explicit Timed(ID3D12Device* d, const Inputs& in) : device(d) {
        D3D12_COMMAND_QUEUE_DESC desc{};
        desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        success(device->CreateCommandQueue(&desc, IID_PPV_ARGS(&queue)), "measurement queue");
        success(queue->GetTimestampFrequency(&gpuHz), "timestamp frequency");
        require(gpuHz >= 100000 && gpuHz <= 100000000000ull, "unusable timestamp scale");
        success(device->CreateCommandAllocator(desc.Type, IID_PPV_ARGS(&allocator)), "measurement allocator");
        success(device->CreateCommandList(0, desc.Type, allocator.Get(), nullptr,
                                          IID_PPV_ARGS(&commands)), "measurement list");
        success(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)), "measurement fence");
        event.reset(CreateEventW(nullptr, FALSE, FALSE, nullptr));
        require(bool(event), "measurement event");
        D3D12_QUERY_HEAP_DESC queries{D3D12_QUERY_HEAP_TYPE_TIMESTAMP, stamps, 0};
        success(device->CreateQueryHeap(&queries, IID_PPV_ARGS(&timers)), "timestamp heap");
        readback = original::buffer(device, stamps*sizeof(L), D3D12_HEAP_TYPE_READBACK);
        for (auto& t : targets)
            t = std::make_unique<original::Target>(device, in.width, in.height, in.before, in.flags);
    }
    struct Calibration {
        L a{}, gpu{}, cpu{}, b{};
        void emit(std::ostream& out) const { out << '[' << a << ',' << gpu << ',' << cpu << ',' << b << ']'; }
    };
    Calibration calibrate() const {
        Calibration c{};
        c.a = qpc();
        success(queue->GetClockCalibration(&c.gpu, &c.cpu), "timestamp calibration");
        c.b = qpc();
        require(c.gpu && c.cpu >= c.a && c.cpu <= c.b, "QPC calibration bracket");
        return c;
    }
    void submit(L point) noexcept {
        using original::device_detail::pending_error;
        ID3D12CommandList* lists[] = {commands.Get()};
        queue->ExecuteCommandLists(1, lists);
        if (queue->Signal(fence.Get(), point) != S_OK) pending_error(81);
        if (WaitForSingleObject(event.get(), 30000) != WAIT_OBJECT_0) pending_error(82);
        if (fence->GetCompletedValue() != point) pending_error(83);
        if (device->GetDeviceRemovedReason() != S_OK) pending_error(84);
    }
    void blocks(std::ostream& out, const Inputs& in, const Immutable& data, const Pipelines& psos) {
        constexpr const char* orders[] = {"ABDC","BCAD","CDBA","DACB","DACB","CDBA","BCAD","ABDC"};
        out << ",\"gpu_hz\":" << gpuHz << ",\"query_readback\":"
            << Ledger::requirement(device, readback->GetDesc()) << ",\"blocks\":[";
        L point = 0;
        for (const char* order : orders) {
            if (point) {
                success(allocator->Reset(), "measurement allocator reset");
                success(commands->Reset(allocator.Get(), nullptr), "measurement list reset");
                out << ',';
            }
            std::array<L,stamps> cpu{}, gpu{};
            auto* list = commands.Get();
            for (U i=0; i<slots; ++i) {
                const U arm = labelArm(order[i]);
                auto& target = *targets[i];
                target.begin(list);
                list->EndQuery(timers.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 2*i);
                cpu[2*i] = qpc();
                data.draw(list, psos[arm], in, arm, 3);
                cpu[2*i+1] = qpc();
                list->EndQuery(timers.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 2*i+1);
                target.finish(list);
            }
            list->ResolveQueryData(timers.Get(), D3D12_QUERY_TYPE_TIMESTAMP, 0, stamps, readback.Get(), 0);
            success(list->Close(), "measurement close");
            require(fence->GetCompletedValue() == point, "measurement fence state");
            success(fence->SetEventOnCompletion(++point, event.get()), "measurement event arm");
            success(device->GetDeviceRemovedReason(), "device before submit");
            const auto pre = calibrate();
            const L start = qpc();
            submit(point);
            const L end = qpc();
            const auto post = calibrate();
            L rate = 0;
            success(queue->GetTimestampFrequency(&rate), "measurement clock");
            require(rate == gpuHz && pre.gpu > previous && end > start, "measurement frequency or order");
            D3D12_RANGE range{0,sizeof(gpu)};
            void* mapping{};
            success(readback->Map(0, &range, &mapping), "timestamp mapping");
            require(mapping != nullptr, "null timestamp address");
            std::memcpy(gpu.data(), mapping, sizeof(gpu));
            D3D12_RANGE empty{0,0};
            readback->Unmap(0, &empty);
            out << "{\"order\":\"" << order << "\",\"fence\":" << point << ",\"pre\":";
            pre.emit(out);
            out << ",\"submit\":[" << start << ',' << end << "],\"post\":";
            post.emit(out);
            out << ",\"observations\":[";
            L last = pre.gpu;
            for (U i=0; i<slots; ++i) {
                const U j = 2*i;
                require(gpu[j] > last && gpu[j+1] > gpu[j] && gpu[j+1]-gpu[j] >= 16 &&
                        gpu[j+1] < post.gpu && cpu[j+1] > cpu[j], "unresolved timestamp");
                last = gpu[j+1];
                const auto diff = targets[i]->compare(in.expected);
                require(!diff, "timed target mismatch");
                out << (i ? "," : "") << "[\"" << order[i] << "\"," << cpu[j] << ',' << cpu[j+1]
                    << ',' << gpu[j] << ',' << gpu[j+1] << ',' << diff << ']';
            }
            previous = post.gpu;
            out << "]}";
        }
        out << ']';
    }
};
} // namespace direct_replay
