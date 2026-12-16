# Retiring idle streamed texture pages

This experiment is off by default. Use a Windows replay build without diagnostics, native D3D12, `LARP_STREAM_UNIFIED=high_water`, `LARP_COMPACT_TEXTURES=worker` and `LARP_COLD_PAGE_RETIRE=1`. Leave `LARP_WEAK_MIP_SUFFIX` off. An inactive explicit allocator, an incompatible launch or a missing worker disables action. The separate `LARP_WATER_ELIGIBILITY=1` diagnostic remains optional and retains its own scan and time limit.

## Evidence and scope

Discovery06 failed its grading check and remains excluded. Its independent structural stream reader verified 731 allocator censuses. At the last census 1,598.56 MiB was held in heaps, comprising 1,328.56 MiB occupied, 264.63 MiB internal gaps and 5.38 MiB empty. Between the first and last input timestamps 44 ownership surveys completed and 32 timed out. The completed surveys showed a median 131.81 MiB of stable cold page capacity, with a maximum of 239.125 MiB. At that maximum the pages contained 85.81 MiB of payload. The largest proposed evacuation of an actively shown page was 7.875 MiB. Prior cold observations changed on 21 of the 44 surveys.

These are unscored diagnostic observations with null route labels. Stable cold capacity is an upper bound on a candidate set at one instant. It includes payload, and the new release guards are stricter. The numbers establish neither a realized reduction nor a physical residency change.

## Admission

1. Mark only complete, named, non-CPU-readable, unshifted ordinary color mip suffixes at successful fresh store insertion. Require one unambiguous 2D slice and exact descriptor and mip numbering. All newly read pieces must be present under the existing publication rules. For a partial change the remaining levels must be copied in order from a previously proved complete image of the same content, description and source owner. Loaded and unindexed handles are excluded. A miss still follows the ordinary read, detile, upload and retained-level copy path.
2. At most once per 60 frames, the compaction worker takes a nonblocking explicit-page census and visits kept entries only. A negative index skips known placements outside these heaps. A missing or uncertain owner cannot cover a physical piece. Require every occupied width exactly once from a distinct settled resource. Require at most 48 members, 16 MiB occupied, half utilization and an existing spare. Choose at most one page, preferring the largest amount of stranded capacity. There are no movement destinations or new copies.
3. Require the same page serial, keep epochs and respective widths on two consecutive successful observations 60–120 frames apart. Every new keep after a hit, replacement or compaction gets a new tick. A missed pass discards the previous proof. The previous observation's submission watermark must have completed before the new survey. The 2 ms read deadline is checked periodically. It limits admission and cannot guarantee wall-clock duration under preemption.
4. Under exclusive `MIPS.try_write`, re-read all keep ticks, names, index entries, provenance, size, resource identities and settled state. `Arc::get_mut` must succeed independently for every member, excluding both other strong leases and outstanding weak references. Recheck the complete multiset of physical widths. A 500 µs precommit cutoff rejects slow validation. At the decision instant the allocator must accept a nonblocking watch under its occupancy mutex with the same unsaturated revision, serial, identity, capacity and occupancy, plus a current spare. The watch performs no allocation, trace callback, driver call or wait.
5. After admission, detach all cache holds before releasing the exclusive store lock. No existing handle, descriptor, mapping or queue is edited. No speculative `Store::going` or pressure credit is issued. Drop detached entries outside both locks. Existing `Hosted::drop`, `host::retire`, submission fences and final COM Piece destruction determine actual reuse. A later allocator claim cancels attribution to this episode. It cannot claim a still-occupied range.

## Accounting and checks

The `cold page retirement` line contains cumulative counters. `pages` and `capacity` count accepted watches. `reused` includes any subsequent claim before the page empties, even a failed placement. `spared` counts retention as the spare. `disposed` counts pages removed from the allocator at final Piece return with no intervening claim. Each outcome has a corresponding byte count. The residual is pending. Do not infer a driver residency reduction from a release event. Cross-check actual disposals with PFSTRM03 op11 when tracing is enabled. A busy counter read omits that observation.

`dropped` and `bytes` measure payload removed from the named cache. A bounded history retains at most 1,024 exact names and description keys without object references. A recently evicted name blocks another cold eviction for 1,200 frames. The first exact new miss in that period increments `read_requests` or `drop_requests`, depending on whether new levels are requested. `rebuilt` measures a subsequent complete, freshly indexed image of the matching name and key. The corresponding byte fields count the previous allocation's payload. A preexisting or competing change may complete first. `already_open` covers a matching reindex before a new miss and `unrelated` a superseding description. These counters cannot attribute I/O or GPU copies to a specific request. Expiry and failed requests limit coverage.

Run the focused Windows checks as a batch with the related allocator changes.

```powershell
cargo test --locked -p larp-gpu --lib --features replay -- mips::maintenance::eligibility --test-threads=1
cargo test --locked -p larp-gpu --lib --features replay -- mips::weak_suffix --test-threads=1
```

The CPU fixtures substitute only the placed-resource observation and final allocator admission for inert owners. C++ static assertions exercise the mutually exclusive outcome transitions. The separate ignored WARP fixture uses two 64 MiB pages, no command queue and no output files. Leave `LARP_TEST_WATER_ADAPTER` unset. It checks stale revisions, delayed COM destruction, reuse before release and a disappearing spare.

```powershell
cargo test --locked -p larp-gpu --lib --features replay -- texheap::high_water_test::cold_page_watch_requires_final_release_without_an_intervening_claim --ignored --exact --test-threads=1
```

Before retaining this arm, compare controls with matched stream histories, measured time-weighted capacity and actual local and nonlocal residency. Charge regrowth, storage and upload work, lock contention and tail latency. Reject any missed read, changed image, behavior or compatibility regression. No live result is claimed here.
