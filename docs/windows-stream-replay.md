# Streamed texture allocation lifetimes

## Why start here

During the C01 and C02 waterfront diagnostics the alias demand projection
reached 1,481.44 and 1,478.94 MiB of host requests respectively, over
396.35 MiB of unique guest bytes. Both runs had zero exact span savings.
Requests provide neither complete initialization coverage nor a last GPU
reader. The water-edge retention case in `poolheap.rs` survives a transition
through UNDEFINED. A computed descriptor index can also escape `Host::Touch`.
Keep every existing alias guard.

The streamed heaps offer an independent problem with measurable ownership.
Both runs used a 128 MiB top block. Sampled capacity stayed high while live
allocations decreased. The figures are MiB as printed by the allocator
and can differ by one due to truncation.

| Run | First large pool capacity / occupied | Final capacity / occupied | Final free | Kept mips | Compacted textures |
| --- | ---: | ---: | ---: | ---: | ---: |
| C01 | 1,984 / 1,581 | 1,984 / 1,318 | 665 | 417 | 0 |
| C02 | 2,016 / 1,587 | 1,952 / 1,327 | 624 | 426 | 0 |

The five D3D12MA pools have blocks of 64, 128, 32, 64 and 128 MiB.
With one empty block per pool at most 416 MiB could sit in those blocks.
That leaves at least about 249 and 208 MiB inside occupied blocks under
the usual empty-block policy and assuming consistent readings. A hole can
be too small or unsuitable for the next request. Neither figure measures
recoverable VRAM. Kept mips already contribute to occupancy. The layer's
broader streamed memory category also includes detiling scratch.

## Capture and replay

Choose a new local file outside the checkout for each diagnostic run.

```powershell
$env:LARP_STREAM_TRACE = Join-Path $HOME "PuffinLab\stream01.bin"
# Run the normal diagnostic route, then clear the variable for scored runs.
Remove-Item Env:LARP_STREAM_TRACE
python scripts/translation_stream_replay.py "$HOME\PuffinLab\stream01.bin"
python scripts/tests/test_translation_stream_replay.py
cargo test --locked -p larp-gpu --lib texheap:: -- --test-threads=1
```

The 2026-12-15 desktop run passed all nine focused Rust tests, including
two recorder tests. A separate run of the allocator failure test with
`--nocapture` verified that the WARP test ran without skipping. The
callback observed both cancelled attempts, successful placement, matching
pool and allocator byte counts, and final release. Eight offline Python
tests passed, including corruption rejection, concurrent retirement,
fixed per-class policies and 2,000 randomized placement decisions.

Only an absolute path to a **new** `.bin` file enables capture. The
diagnostic writer samples allocation statistics roughly four times per
second. Check the launcher log for enablement and reject any early-stop
warning. The first timestamp is the allocator startup time in UTC
microseconds. Subtract `origin_utc_us` from the desired UTC interval to set
`--start-us` and `--end-us`. Playback always reconstructs ownership from
startup. The comparison uses only checkpoints inside the requested
interval. Verify the reported endpoints and maximum checkpoint gap against
route markers. Background capture stops with the process. A final incomplete
batch can remain in memory. Preserve the source file and reported SHA-256.

The normal path has no tracing thread, trace locks, buffer writes or
additional resource queries. The diagnostic uses two 2 MiB buffers and
caps the payload at 128 MiB. It emits elapsed time, anonymous allocation
and heap occupancy IDs, pool type, size, alignment, offset and operation.
No addresses, COM handles, descriptor contents or texture data enter the
file. IDs for a heap change after it empties. Use allocator statistics to
count retained empty blocks. A reoccupied block may have been reused.

The capture starts an attempt before D3D12MA allocation. It records any
piece created in a heap, whether resource creation succeeded, and both
sides of the final allocation release. This preserves ownership through
descriptor retention and submitted work. Failed small placements, fallback
attempts, relocations and cancelled attempts are visible separately.
The internal retry of the same request after a no-growth refusal remains
one attempt. A cancellation before a piece exists can include a temporary
reservation. The replay charges the request for the full attempt, which
can conservatively increase modeled growth.

Checkpoints read block and allocation bytes for each pool and the complete
allocator when no operation is pending. The recorder discards a reading if
any event intervenes. The decoder checks sequence numbers, chained CRCs,
allocation state transitions, alignment, heap bounds, live overlap, exact
pool charges and total occupancy. It rejects overflows, corrupted packets
and missing checkpoints. It counts complete events after the final census
separately and excludes them from the sample window. Active allocations
at the last checkpoint remain occupied. Snapshot ages measure time since
allocation began. They cannot identify the particular reference owner.

## Reading the models

The offline allocator makes online decisions using size, alignment and
pool class. It starts from an empty process, charges every request from
begin through final release, and never moves a live resource. A sorted
free-range index selects the smallest fitting span and coalesces adjacent
holes on retirement. A separate 4 KiB occupancy map checks every placement.
The RT/depth class stays separate. Dedicated requests stay dedicated.
Oversized model requests get a heap of their own.

| Model | Blocks in MiB by class 0–4 | Empty spares per class |
| --- | --- | ---: |
| matching_classes | Same block sizes as capture | 1 |
| 64MiB | 32, 64, 16, 32, 64 | 1 |
| 32MiB_no_spare | 16, 32, 8, 16, 32 | 0 |
| 64MiB_merged | Shared 64 for medium, large and extra-large. Separate 64 for targets and 16 for small | 1 |

The measured capacity comes directly from D3D12MA. Occupied bytes are
the simultaneous demand floor under these ownership constraints. Reported
peaks are sampled. Time means and byte-seconds use the previous sample
through each interval. Compare both pooled and dedicated creation counts
when ranking candidates. Extra creation can cause CPU stalls. D3D12MA
may release its empty spare earlier than the model.

The `pools` section separates retained empty blocks and holes inside
occupied heaps by class. Measured block count increases give a lower
bound on actual creation because a block could be made and released
between checkpoints. Use `--blocks-mib 32 64 16 32 64` to provide an
additional fixed five-class layout in medium, RT/depth, 4 KiB, large
and extra-large order. Each value must be 4 to 256 MiB.

Freeze model decisions before testing a separate traversal or combat
capture. The closest existing isolated experiment is
`LARP_TEX_BLOCK_MB=64`, which retains the original non-target dedicated
threshold. Keep the cache, streaming pressure, mip levels and compaction
policy unchanged. Actual same-device placement and release timings,
physical memory counters, repeated in-game tails and image checks are
required before adoption. This replay evaluates a layout for the
recorded demand. It cannot certify an independently optimized native renderer
or a percentage of the full memory target.
