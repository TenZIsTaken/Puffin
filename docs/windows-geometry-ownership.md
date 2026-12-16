# Sparse geometry ownership on Windows

Can the existing holes outside two ordinary 128 MiB card heaps hold every
live geometry chunk in those two heaps? Emptying two would leave one empty
spare and one potential release. The [older allocator observations](windows-footprint.md#local-storage-and-placement)
put this within the aggregate capacity of C02 at all five snapshots and
outside that of B01. They lack the individual owners and holes. Neither
case establishes a physical VRAM saving.

For a future **unscored** native Windows replay diagnostic, set both
`LARP_GEOMETRY_OWNERS=1` and `LARP_MEM_LOG=1` on the test process.
The diagnostics feature, Wine and macOS are excluded. Keep it out of a
scored process. No additional per-allocation or release records are needed.
The [observer](../crates/larp-gpu/src/heaps/geometry_ownership.rs) uses the
existing periodic card-space report. Its scratch vector of up to 4,096
intervals is reserved before trying any locks and dropped after the sample.

## Evidence from one sample

* Require a complete `geometry ownership snapshot` with a corresponding
  `card buffer heap space` row. Compare ordinary heap count, growth count,
  capacity and free bytes after converting the latter row's KiB. The two
  records use the same locked sample. The pressure and DXGI polls are
  separate observations.
* Count every `geometry ownership skipped` reason separately. Busy locks,
  unsupported sizes, backoff, limit violations and inconsistent maps do
  not establish zero opportunity. Never augment a missed interval with
  the ordinary summary. A 1 ms admission budget is checked periodically
  during capture and before returning the snapshot. Scheduling can
  exceed it. The model runs after releasing the locks.
* Capacity equals free plus active, pending, idle, dead and unproven bytes.
  All four known occupied categories refer only to registered 4 MiB
  geometry allocations. Unproven includes ordinary placed buffers, lost
  cuts and tiles removed from the registry but still awaiting retirement.
  Never infer an owner from allocation size.
* `owner_pairs` requires two live heaps each covered exactly by free holes
  and active sparse geometry chunks. If one heap is already empty, it
  must be one of the pair. Idle-only heaps are counted separately and
  never presumed released. `sufficient_bytes_pairs` also requires enough
  free bytes outside the pair. `placement_pairs` then requires a complete
  fit. With identical chunks and 64 KiB alignment, a hole of length L
  admits exactly floor(L / 4 MiB) placements. Never bridge holes, place
  into an evacuated source, or add the benefits of competing pairs.
* Only with `witness=true` interpret source bytes, chunks, destination
  slots and destination heaps. The [model](../crates/larp-gpu/src/heaps/geometry_ownership/model.rs)
  enumerates one minimum-byte assignment with distinct aligned cuts.
  Source bytes are the contents that would need preservation. They are
  neither bytes freed nor a transfer-cost estimate.

## What remains unproved

Both locks are tried in the existing sparse registry then heap pool
order. Current slot and physical heap identity must agree, and every
registered extent must be disjoint from every other extent and free
hole. No pointer or plan escapes. A registry mapping may be marked
before the queue sees it. A user count does not certify completion of
graphics, compute or copy work. No mapping, reservation, command, fence,
resource lifetime or allocator policy changes.

Before any move, require a fresh proof under the actual submission and
publication protocol, pin all destinations, order all three queues,
preserve every byte including GPU writes, and retire the old mapping only
after completion. Charge scratch space and synchronization. A later
experiment would still need actual heap destruction, no regrowth, matched
memory-segment and residency evidence, and full visual and timing checks.

Run the isolated pure tests with
`cargo test --locked -p larp-gpu --lib --features replay -- heaps::geometry_ownership::model::tests`.
The bitmap oracle enumerates all 1,024 masks of ten free or occupied units
and searches explicitly for two disjoint four-unit placements.
