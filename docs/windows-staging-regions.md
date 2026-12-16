# Sharing upload memory across producers

## Decision on 16 December 2026

[The allocator](../crates/larp-gpu/src/staging/regions.rs) divides a 16 MiB upload buffer into independently retired regions. The [shard adapter](../crates/larp-gpu/src/staging/shard.rs) enables this for the eight unlocked feed producers on native Windows when `LARP_STAGING_REGIONS=1`. The default is off. The target is less reserved system upload memory while preserving every CPU snapshot and GPU copy. There is no evidence yet of a live memory reduction, a performance benefit or native parity.

Persistent **destination** reuse needs stronger evidence. Of the 57.664 decimal MB/frame in [C02](windows-short-gaps.md), the fed heap accounted for 33.276, Object for 16.203 and Taken for 8.048. The fed heap can contain GPU-owned bytes, and its coalescer deliberately takes new title reads for some gaps at submission time. Taken may have GPU writers. Even an Object that remained in the read-only class can be reachable via a raw UAV in the by-address directory. The [Object comparison](windows-owned-versions.md) is observational. Exact equality of two CPU snapshots alone cannot justify skipping any of these writes. Reusing identical **source** payloads would still require a live immutable upload allocation and a trusted byte comparison, typically another CPU image. No archived trace measures the unchanged fraction. This allocator reuses the storage only after completion and always accepts new bytes.

## Evidence and limits

The [current allocator](../crates/larp-gpu/src/staging.rs) appends to 16 MiB arenas in each owner. Each arena stays with its owner until trimming. A single waiting piece or unfinished submission pins its older bytes. In [heapfeed](../crates/larp-gpu/src/heapfeed.rs), each of eight shards owns staging, plus the submit-side coalescer and a separate single-lock feed. [The owned queue](../crates/larp-gpu/src/shadow.rs) shares staging between Object and Taken. Ten simultaneous active owners could each carry a partially filled current arena. The archived copy counts establish a workload for this design. They cannot identify the active producers or occupancy of each arena.

In the private launcher logs, select `host buffer heap space kind="upload"` between the first and last of six right-stick markers. Use `capacity_kib - free_kib` for occupied capacity and `empty_kib` for completely empty heaps. Divide by 1,024 for MiB. Both runs sampled six 128 MiB heaps. Samples are sparse and include unrelated upload users.

| Run | Samples | Capacity MiB | Occupied MiB, min–max | Mean occupied MiB | Entirely empty MiB, min–max |
| --- | ---: | ---: | ---: | ---: | ---: |
| C01 | 11 | 768 | 416.625–460.125 | 437.034 | 128–256 |
| C02 | 11 | 768 | 416.375–464.375 | 436.307 | 128–256 |

Only a fraction of occupied space can belong to the proposed regions. [Trimming spare upload heaps](windows-compact-heaps.md) separately targets already-empty heaps. Reducing occupied space may leave pool capacity unchanged if another live resource pins each heap. Never sum projections for these experiments with process commit or device measurements.

## Integration

The current integration covers cuts in `written_sharded` that require staging and are at most 4 MiB. Small announcements still normally go to the cached-RAM scratch, with overflow following the regular staging decision. The single-lock feed, Object and Taken, and the submit-side coalescer retain their existing allocators. `LARP_HEAP_PACKED` remains independently selectable for the coalescer. `LARP_UPLOAD_TAILS` still governs the ordinary fallback. Disabled unlocked feeds, the active direct heap and diagnostic heap checking continue to bypass the sharded producer path. An opt-in alone does not establish that a sample reached this path.

1. Keep a single device-lifetime store of distinct, persistently mapped 16 MiB upload resources. Acquire its lock only on region refill and trim. Call no D3D12 routine under that lock. Reserve in the existing allocation path outside the producer lock, then revalidate the current owner's requirement before consuming the result. `Need::Grow` requests a fresh backing. Supply it after creation and release any surplus after unlocking. The store admits at most 32 backings, 512 MiB in total. A refused request or pressure uses ordinary staging. The bound excludes temporary creations and ordinary fallback buffers.
2. Keep the current region per owner and an indexed slot for each outstanding region until all its reservations have been taken. Each initial region covers 1–4 MiB in 256 KiB units. A cut returns its absolute offset in the parent and charges the same 16-byte alignment as ordinary staging. `Piece.data` uses the **parent** mapping plus that absolute offset. A high index bit distinguishes shared slots from ordinary arena indices. The producer queue cannot merge cuts from different slots even if they share a parent. The final copy planner may merge copies when both actual offsets and destinations are contiguous.
3. The adapter preserves separate regions on refill. In-place extension remains confined to the CPU model. It can pin a larger prefix, as the synthetic comparison below demonstrates. Production keeps shared-store access outside the shard lock. A competing producer can install a different current region during refill. The caller retries against that region first, and releases an unused incoming region or allocation outside the lock.
4. Leave producer snapshots, sequence numbers, writer generations, direct-write rejection, gap reads, copy planning, pairing and submit ordering unchanged. The current submission may mark a reservation taken before all producer writes finish. Keep `writers_done`, both drains, `behind_copies` and all resource holds. The store accepts only the existing contiguous `host::finished()` horizon. A local queue fence, copy signal, frame counter or mere assignment to a submission cannot authorize reuse.
5. At each original `taken_many` call, hand off the actual reservation count and submission number. Merged entries can represent several reservations. A packed reservation represents one. Reject any false handoff result as an integration error. Release an exhausted or replaced slot when no cuts are pending, even if the GPU has not finished. Each released unit publishes the greatest consuming submission. The store checks completion before assigning it again. Dropping a region with missing handoffs permanently quarantines its units within the store. No successful validation may encounter this case.
6. Retain current-region expiry for dormant shards. Trim the store in the existing sweep and release returned COM handles outside all locks. The ordinary five-second inactivity rule frees a dormant shard's current region. The store separately keeps one completed spare backing for up to five seconds of observed idleness. Busy sweep skips and a concurrent release can delay trimming. Keep dedicated uploads over 4 MiB, their ownership and their retirement unchanged.

### Reading the opt-in

With `LARP_SUBMIT_TIMINGS=1`, each `sharded staging regions` row reports raw interval totals for shared `cuts`, payload `bytes`, successfully `installed` regions, and eligible cuts sent to ordinary staging (`fallback`, `fallback_bytes`). Discard runs with allocation failures or invalid handoff counts. Divide the summed values by summed `frames` over complete route windows. `backings` counts the store's current 16 MiB resources. `busy_bytes` counts units held by a producer or still awaiting completion, including unusable tails. These gauges can change during sampling. Neither covers dedicated uploads, ordinary staging, scratch or the underlying 128 MiB heap free space. Compare them to the separate whole-process observations. Check for extra waits and more frequent handoffs under contention.

## Focused CPU results

Run in the configured Windows SDK shell. No renderer or title data is needed.

```powershell
$exe = "$HOME\PuffinLab\tests\regions-03.exe"
rustc --edition=2024 -D unused_must_use --test crates\larp-gpu\src\staging\regions.rs -o $exe
& $exe --nocapture
```

Nine [tests](../crates/larp-gpu/src/staging/regions/tests.rs) passed in `regions-03.log`. They cover the latest fence, partial and out-of-order handoffs, abandoned cuts, concurrent claims, stale and busy neighbors, out-of-budget fallback, surplus creation, idle trimming and byte survival over 128 rotating epochs.

The new [adapter cases](../crates/larp-gpu/src/staging/shard/tests.rs) cover ordinary and dedicated requests, a competing refill, outstanding slots during rollover, dormant expiry and eight producers filling two delayed generations in reverse order. The integrated replay selection passed all five adapter and nine allocator cases plus the existing `staging::` and `heapfeed::` checks (`plan-integration-07.log`).

The [offscreen copy check](../crates/larp-gpu/src/staging/shard/tests/hardware.rs) passed on 16 December (`stage-device-01.log`). Across eight shard owners one mapped 16 MiB buffer supplied 16 regions per pass. Every byte of both 16,776,896-byte GPU payloads matched the independent address pattern. The regions were unavailable until the submission finished. The second pass used the same backing with reversed owners and different contents. The test covers real GPU copies, handoffs and completion in sequence. It does not race live CPU producers against gameplay or measure memory savings.

Run alone in an isolated SDK shell with a fresh process and no other switches.

```powershell
$env:LARP_STAGING_REGIONS = '1'
cargo test --locked -p larp-gpu --lib --features replay staging::shard::tests::hardware::shared_shards_copy_exact_bytes_and_reuse_after_completion -- --ignored --exact --test-threads=1 --nocapture
```

An independent ordinary-arena model uses first reusable backing after current exhaustion, no optional tail search and no trim. Both policies received the same constructed 64 frames, 16 submission steps per frame and 48 outstanding steps. Each step gives eight producers one 128 KiB cut apiece, another producer 32 cuts of 32 KiB each and the last five cuts of 300 KiB each. This is 58,130,432 bytes per synthetic frame. The test checks every pair of adjacent sorted live ranges after every step. Counts below are backing resources, each 16 MiB. Neither the sizes nor the retirement lag came from a gameplay trace. The ten-producer model applies the experimental policy to all ten. The integration covers only the eight shards.

| Synthetic sequence | Ordinary | Shared | Shared with extension |
| --- | ---: | ---: | ---: |
| Ten producers | 26 | 12 | 13 |
| One producer, 31 cuts of 512 KiB + 16 bytes | 1 | 2 | 1 |
| Two alternating producers, 31 such cuts each | 2 | 4 | 4 |

The ordinary allocator wins the alternating example because each new region strands almost half its initial space and a neighbor can prevent growth. Additional risks include higher refill frequency, region metadata, false sharing and contention on the cold allocation path. Before enabling by default, compare occupied and allocated heap sizes, process memory, pending reservations, fallback frequency, guarded source bytes, effective emitted bytes, queue waits, frame times and rendering correctness under the [grouped validation policy](windows-native-goal.md). The [copy replay](windows-copy-replay.md) ranks identities within a list only. It cannot recover cross-submission source lifetimes, the completion horizon or producer ownership.
