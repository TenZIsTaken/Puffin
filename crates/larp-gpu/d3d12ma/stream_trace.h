// ABI with src/texheap/trace.rs. Only anonymous integers cross this boundary.
// A scope starts before AllocateMemory. A Piece takes its ID if made. Failed
// candidates close the scope even on an exception in an allocator map.
#pragma once

using StreamEvent = UINT32 (*)(UINT32, UINT32, UINT64, UINT64);

struct StreamAttempt {
    StreamEvent emit;
    UINT32 id;
    StreamAttempt(StreamEvent callback, int pool, const D3D12_RESOURCE_ALLOCATION_INFO& info,
                  bool move = false) noexcept : emit(callback), id(0) {
        if (emit) id = emit(1, (pool < 0 ? 5u : UINT32(pool)) | (move ? 8u : 0u), info.SizeInBytes, info.Alignment);
    }
    ~StreamAttempt() noexcept {
        if (id) emit(7, id, 0, 0);
    }
    void claimed(UINT64 epoch, UINT64 offset) noexcept {
        if (id) emit(2, id, epoch, offset);
        id = 0;
    }
};
