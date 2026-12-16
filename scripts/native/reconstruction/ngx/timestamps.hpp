#pragma once
#include "../../select-raw/context.hpp"
#include <array>
#include <cstring>

namespace rrseq {
class Timestamps {
    static constexpr UINT count = 4;
    using List = ID3D12GraphicsCommandList;
    using Row = std::array<UINT64,count>;
    select_raw::Context& context;
    Microsoft::WRL::ComPtr<ID3D12QueryHeap> slots;
    select_raw::Resource result;
    UINT next=0;
    UINT64 awaited=0, previous=0;
public:
    explicit Timestamps(select_raw::Context& c) : context(c) {
        D3D12_QUERY_HEAP_DESC desc{};
        desc.Type=D3D12_QUERY_HEAP_TYPE_TIMESTAMP;
        desc.Count=count;
        select_raw::ok(c.device->CreateQueryHeap(&desc,IID_PPV_ARGS(&slots)), "create timestamp slots");
        result=c.buffer(sizeof(Row),D3D12_HEAP_TYPE_READBACK,D3D12_RESOURCE_STATE_COPY_DEST);
        select_raw::require(c.hz!=0 && c.queue->GetDesc().Type==D3D12_COMMAND_LIST_TYPE_DIRECT,
                            "expected a direct queue clock");
    }
    void mark(List* list, UINT index) {
        select_raw::require(!awaited && index==next && next<count && list==context.list.Get(),
                            "invalid timestamp sequence");
        list->EndQuery(slots.Get(),D3D12_QUERY_TYPE_TIMESTAMP,next++);
    }
    void resolve(List* list) {
        select_raw::require(!awaited && next==count && list==context.list.Get() && context.sent<UINT64_MAX-1,
                            "timestamp resolve before all boundaries");
        list->ResolveQueryData(slots.Get(),D3D12_QUERY_TYPE_TIMESTAMP,0,count,result.Get(),0);
        awaited=context.sent+1;
    }
    Row finish() {
        select_raw::require(awaited && context.sent==awaited && context.fence->GetCompletedValue()==awaited,
                            "timestamp data not retired");
        const D3D12_RANGE range{0,sizeof(Row)}, none{};
        void* mapped=nullptr;
        select_raw::ok(result->Map(0,&range,&mapped),"timestamp map");
        Row row{};
        std::memcpy(row.data(),mapped,sizeof(row));
        result->Unmap(0,&none);
        for (UINT64 stamp:row) {
            select_raw::require(stamp>previous && stamp!=UINT64_MAX,"non-monotone timestamp data");
            previous=stamp;
        }
        next=0;
        awaited=0;
        return row;
    }
};
} // namespace rrseq
