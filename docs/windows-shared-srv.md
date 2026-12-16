# Sharing immutable promoted descriptors

The C02 diagnostic reported about 1,383 promoted bundles created and 28,398 descriptor copies per frame. Those counts include tables that cannot be shared. A useful comparison requires measuring how often different active recordings resolve exactly the same ordered sources on the same heap, and whether using the shared result saves worker time.

The [experimental binder](../crates/larp-gpu/src/draw/shared_srv.rs) is available with `LARP_SHARED_SRV_BUNDLES=1` on native Windows replay with late submission. It is off by default. Keep it off when comparing the render05 compiler treatments. Moving bindings into shader constants changes the population that reaches this cache.

## Ownership and failure handling

1. Perform the ordinary source lookup and all per-recording readiness, transition and use checks. Prefer the recording's existing local cache. After a miss, consider only whole groups of 4–64 entries in the current physical heap. Require the current recording's own live serial and named source slots. Check positive creation metadata for buffers, including the internal confirmation bit and the precise shift. A public resource shape or a matching source index alone is insufficient.
2. Require each active source index and its [nonwrapping publication generation](../crates/larp-gpu/src/descriptor/stage/shared_srv.rs). A recycled slot, an unbacked view or a different heap cannot hit. Compare the complete ordered vector. A hash only selects a possible directory entry. Invalid or exhausted generations stay ineligible. Dynamic singles and writable groups remain private.
3. A hit retains the prior immutable destination. A miss may publish an exact-size standalone run. Publication races may create duplicates. Include both in the budget. The directory has 2,048 weak cells and does no allocator or device work under its lock. Refuse on contention, collision, missing proof or insufficient capacity. Preserve ordinary binding on refusal.
4. Each physical list holds a ticket, including split continuations. A ticket keeps the runs and the original staged lifetime through final release. A dropped tail cannot invalidate an earlier in-flight part. A recorded but abandoned, unsubmitted wrapper with shared leases bypasses the idle back pool. Detached, queued and submitted wrappers retain their own lifecycle.
5. Stamp storage costs 1 MiB at 262,144 slots. Bound live destinations to 2,048 slots across recordings and to 128 runs per recording. The additional allocator headroom check is a concurrent observation. It cannot guarantee future free space. Measure heap pressure, ordinary allocation refusals and fallbacks under competing publications.

## Decision

The nine focused ownership, generation, shape, budget, retirement and abandonment tests passed with the promoted-program, manifest and thin-list checks. Two unrelated hardware tests were gated. Hardware descriptor contents and actual hit rate remain open.

At a future combined diagnostic collect attempts, source declines, contention, pressure, publications, races, hits, saved copies and peak charged slots. Use an identical compiler configuration and record local cache hits independently. Reject any stale publication, dropped work, coverage loss or increased binding failure. Compare submission delays, replayed images, CPU cycles and real frame-time tails separately. No percentage of saved descriptors can be treated as a frame-rate improvement.

## Physical descriptor reuse check on 16 December

The ignored Windows test `draw::shared_srv::device::shared_srv_promoted_staged_readback` passed on adapter 10de:2c05. The isolated test executable exports both Agility entry points and uses the matching private 620 runtime. Set only the experimental shared bundle option for this path. Three rounds, six owners, nine executions and eighteen dispatches checked 1,260 words, including four physically reused slots. Test executable SHA-256 6c4dd7014fd45fde972bd51c7e28a964921d16572db824fae3f949cfc5fec156, tests/shared-device-01/run.log SHA-256 e892e07115c9ac43e05e8ba99347d9c802e48e688310b1d8f419a3fcdd238f48. This covers descriptor contents under that sequence. Actual cross-list hit rate, pressure, GPU cost and title behavior remain open.
