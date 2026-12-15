# Versioned uploads for the Object and Taken queues

Design and independent CPU model, 2026-12-15. No renderer change, live test, native reference timing or parity result. The [testing policy](windows-native-goal.md) calls for the next measurements to be grouped with a substantial integration decision.

## Why start here

[C02](windows-short-gaps.md) recorded these transfers after overlap resolution across 4,597 complete-window frames. Recompute with `python -B scripts/translation_uploads.py PATH_TO_C02`. MB in this table means decimal megabytes.

| Destination | MB per frame | Copies per frame | What can justify fewer writes |
| --- | ---: | ---: | --- |
| Fed heap | 33.276 | 683.49 | Per-range proof of CPU ownership, sequence and gap provenance |
| Object | 16.203 | 72.97 | Exact comparison with the same exclusive destination generation |
| Taken | 8.048 | 9.42 | Earlier snapshots overwritten before the same drain can avoid staging |
| Pieces | 0.137 | 4.38 | Separate mapping and pager protocol |

The two owned classes contribute 42.1% of emitted bytes. Only the Object class, 28.1% of all bytes, is a candidate for cross-drain suppression in this design. Both fractions describe the work to inspect. No archived measurement establishes the fraction with unchanged bytes. A late C02 memory report counted 210 MiB of live uploaded copies. Mirroring that entire pool in system memory would add a large fixed cost even for objects initialized only once.

The earlier [direct heap trial](windows-frame-timing.md) reported 69% of **ranges** written in place on a different machine, with 25.53 FPS versus 25.86 FPS in both regular passes. A direct write still moves the payload. Deferring early packets barely moved route timing. The current short-gap experiment halved block counts in large batches, with inconsistent results in the [B01–B04 crossover](windows-native-journal.md). Command count alone is a weak optimization target.

The heap is larger than the Object stream, but [heapfeed](../crates/larp-gpu/src/heapfeed.rs) assembles snapshots across eight producer shards in C02. It also takes *new* bytes from the title for eligible holes, splits at protected regions and replays conflicting large writes in sequence. A declared GPU write into that heap can survive on the card alone. An earlier equal CPU image does not establish what the GPU now holds. Leave this stream unchanged until ownership and gap provenance are established for individual spans. Changing the heap's actual visibility boundaries to fit this model would invalidate the comparison.

## Architecture

Replace the append-only upload log for qualified destinations with one mutable, whole-object CPU snapshot per **owned drain** and a bounded store of previously enqueued, immutable images. Keep the actual GPU resource, GPU address and descriptors stable. Compare on the CPU before writing to write-combined upload memory. For submissions recording open-lock uses, sample every event exactly as today.

This moves some work from producer threads to submission. A loss on critical-path CPU time, memory pressure or synchronization can outweigh a reduction in transfer bytes. Expose the runtime as opt-in only if implementing the design. Keep the original paths as the control.

1. **Acquire a destination generation.** Assign a fresh identity at materialization of an [uploaded Shadow](../crates/larp-gpu/src/shadow.rs), linked to the allocation and its physical ownership epoch. Use an exact live resource identity for lookups. A title address, a recycled COM pointer, a size, a descriptor or a hash alone cannot identify an allocation. Retain the existing strong reference for the pending copy. An accepted cache entry needs only a generation and its CPU bytes, with a weak link or explicit invalidation so the cache cannot keep a GPU object alive. Never reuse a generation on overflow.
2. **Capture immediately.** Under the existing `OWNED_SENDS` serialization, reserve a full upload piece at the first event in the drain. At first use preserve the table-write-lock then sends-lock order, pre-publication reservation, waiting flag and retry outside both locks. Make additional RAM slots from a preallocated, bounded pool. A later event for that generation under the same lock replaces only the payload in its existing slot. Retain the zeroed recycled suffix of the first upload. Use the same guarded title read, whole-payload zero fill on failure, event counts and diagnostics on every event. Do no host allocation, cross-queue wait or second title read while holding this lock.
3. **Fall back without changing visibility.** On a pool miss, a whole-object reservation can receive immediate producer writes as today. Further writes to that still-pending reservation can replace its prefix under the lock. Freeze that lane for the drain. Never read the mapped write-combined resource on the CPU. If any source, destination or lifetime precondition for collapsing the group is uncertain, keep the chronological original lane from the start. Keep readbacks, direct mappings, aliasable destinations, partial writes and non-owned uploads on their existing paths. Treat late references to a released object as untrusted, retaining its old resource and any pending upload. The model rejects a new producer capture through a stale handle.
4. **Detach at the original boundary.** Swap the pending map out at each call to `owned_sends`, including separate early and late drains in one submission. Preserve each reservation's single arena take, highest submission, wait hint and hold. Producers may now start the next drain. The detached bytes and WC reservation are exclusively owned by this send. A detached snapshot cannot be evicted or overwritten while awaiting publication.
5. **Validate and patch.** Under the ordered submission lock, require a current exclusive generation and a certified accepted image. Compare whole quanta exactly, then copy only selected spans to the full-size reserved WC piece at the same relative offsets. Each command uses `at = start`, `offset = reserved_offset + start` and `len = end - start`. For any failed guard, stage the complete current snapshot, including any first-use tail. A cached image is never obtained by reading a mapped upload. Avoid allocating one new staging reservation per patch. Keep `poolheap::send`, tile waits, the late pair checks, transfer ordering and the separate graphics readback path in [Host::small_send](../crates/larp-gpu/src/host.rs). Count any late pairs lost to the 4,096 comparison bound as a real cost.
6. **Publish and hold.** Only after acceptance by the ordered copy queue, promote the new CPU image and inherit earlier unsignalled or signalled copy dependencies. A proven equal no-op inherits the same debt. A host queue that has never waited for the older write still has to pass `behind_copies`. Preserve the original cuts, waits and all destination holds even when zero commands remain. Keep the WC reservation alive until its submission and all participating queues retire. This conservative version reduces bytes **written** into staging. It still reserves the full region once per destination per drain. There is no assumed reduction in staging capacity or VRAM. A known pre-enqueue refusal can retry the intact frozen batch. An ambiguous failure after execute or device loss must stop reuse and follow existing failure handling.

### Ownership is the critical gate

The [Object class](../crates/larp-gpu/src/bufobj.rs) ordinarily has a CPU writer and GPU readers, but its host buffer can have UAV capability. Its current relaxed `in_class()` check alone cannot authorize suppression. Require an exhaustive writer audit and a serialized invalidation path before enabling cross-drain reuse.

* Use the existing submission lock as the ordering point for GPU-side effects. Collect writer declarations before planning. Revoke before any GPU-write submission, copy destination, direct mapping, alias remap, alternative queue writer, release, replacement or class exit. A writer already scheduled or capable of bypassing the submission lock disqualifies the resource. An epoch check followed by an unlocked writer race is insufficient. Protect independent invalidators with a shared ownership protocol through publication or exclude their resources entirely. Do not take the registration lock in reverse order.
* Admit only uniquely held, nonaliasing buffers. If a retained list can write without going through the invalidation path, that resource cannot participate. Invalidating after the copy was suppressed is too late. A source image from the preceding accepted copy can be used before its physical completion only because the copy queue orders both writes and all consumers retain their fence waits.
* A Taken buffer can have a GPU writer between two identical CPU updates. Always transfer the entire final image at each drain. Coalescing its repeated captures *within* a drain can save WC stores and reservations, never already-resolved destination bytes. Keep this lane off if the data show few same-drain overwrites.
* When no cross-drain ownership proof is available, use same-drain consolidation alone for otherwise eligible independent resources. It requires complete prefix writes, indistinguishable publication order and no other intervening use. A writable fallback that can alias another destination must remain in chronological order. Existing same-submission open-use deduplication stays in place.

## Exact planning and its cost

The [model](../scripts/translation_owned_versions.py) starts with 4 KiB quanta, at most eight spans per object and a per-extra-copy penalty of 4 KiB equivalent bytes. These parameters are hypotheses. For a fixed granularity, trim the unchanged prefix and suffix, then consider each interior clean gap independently. Omitting a gap saves its length and adds one command. Take the largest positive savings until the command budget is exhausted. Leaving ties bridged minimizes command count at equal cost. Production code can retain just the seven largest profitable gaps while comparing. A changed byte anywhere in a quantum dirties the whole quantum. The final partial quantum stops at the actual payload length. Reused stale padding is cleared only on the first upload.

The example RAM bound is 32 MiB and 256 cached images, counting pending, detached and accepted images **together**. Evict only accepted images. A miss can force a full transfer at the next comparison. The model charges payload bytes. A real allocator must budget rounded capacities, metadata and retention separately, measure high-water memory and disable admission under pressure. Compare with a zero-cache version that only reuses pending WC reservations. The synthetic model's Python allocations, simulated WC copies and flight history are outside its cache bound.

## Offline checks

Run from the repository root.

```powershell
python -B scripts/tests/test_translation_owned_versions.py
python -B scripts/translation_owned_versions.py
```

Ten focused tests passed on 2026-12-15. The [independent oracle](../scripts/tests/test_translation_owned_versions.py) captures and applies every chronological byte string with no gap planner, comparison, compression or cache. It compared every destination after each of 723 deterministic randomized drains with zero, tight and ample budgets. Cases include post-cut changes, read failures, new generations, GPU writes and ownership revocation. Directed tests check immutable flight sources, inherited waits, retirement, pre-enqueue refusal, eviction and suffix preservation. Exhaustive enumeration of 256 eight-quantum masks under nine cost and command limits agreed on minimum cost. These tests model ordered critical sections. They cannot prove that the live runtime enforces them.

One synthetic 256 KiB resource is initialized outside the reported drain. Two subsequent captures occur inside that drain. The unmodified upload path would snapshot 512 KiB and emit 256 KiB. These are byte-count controls for the planner.

| Second image relative to initial image | Candidate WC stores | Candidate emitted | Additional cached capture writes |
| --- | ---: | ---: | ---: |
| Identical certified Object | 0 KiB | 0 KiB | 512 KiB |
| One changed byte | 4 KiB | 4 KiB | 512 KiB |
| One changed byte in alternating quanta | 252 KiB | 252 KiB | 512 KiB |
| One changed byte in every quantum | 256 KiB | 256 KiB | 512 KiB |
| Identical Taken | 256 KiB | 256 KiB | 512 KiB |
| Object revoked before capture | 512 KiB | 256 KiB | 0 KiB |

The four certified Object rows also compare 256 KiB of payload against an older image. CPU traffic and a stall on the submitting thread can make dense or alternating changes a regression. No synthetic pattern is assigned a frequency in the game.

## Next engineering decision

1. In a replay-only build, collect the [existing owned counters](windows-owned-uploads.md) and PFCP0001 copy metadata with the next planned integrated diagnostic. `input_bytes - emitted_bytes` per owned class bounds avoidable same-drain staging due to overwrites for the captured lists. Confirm every input destination starts at zero and any shorter update preserves the initialized suffix. A list-local rank in PFCP0001 cannot identify a resource in another drain or establish equality.
2. Add an in-process shadow planner with the same bounded cache and no copy suppression. Feed it the existing single CPU snapshot, never a second title read. Record integer totals per class and size bin for certified coverage, invalidations, eviction, unchanged bytes, changed quanta, gap bytes, extra copies, staging writes, peak retained capacity, lost pairings, producer lock time and added submission time. Keep bytes, addresses, content digests and object identities private to the process. Reject coverage with any unexplained error or missing window. Evaluate multiple command budgets from the same observations.
3. If coverage and savings justify it, port the model behind independent same-drain and cross-drain switches. First compare side effects and held references against the chronological oracle under forced interleavings. Exercise real queue fences, allocation pressure, remapping and stale-generation fallback in the grouped validation batch. Compare candidate and control with identical workload, visual evidence and hardware counters. An independently optimized native upload reference must receive equivalent event timing and writer hazards. No component byte-count result establishes CPU, GPU, memory or gameplay parity.
