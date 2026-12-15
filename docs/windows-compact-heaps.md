# Windows readback and shared heap experiment

The [desktop V02/V03 comparison](windows-commit-map.md#compact-heap-experiment-15-december-2026)
found a 240 MiB reduction in both heap capacity and the corresponding
Windows private reservation size classes over one unscored pair.
The larger-workload regression below remains relevant.

The existing allocator selected CPU-visible heap capacity from the size
of **dedicated GPU memory**. With at least 10 GiB of VRAM, a single 64 KiB
request can keep 128 MiB allocated for the rest of the process, once each
for readbacks and shared scratch. The [earlier laptop
measurements](windows-frame-timing.md#ninth-revision) sampled up to 5 MiB
and 3.44 MiB of use. Desktop observations follow below.

Set `LARP_COMPACT_PC_HEAPS=1` on the test process to try an 8 MiB initial
heap in each pool on the 128 MiB path. Larger first requests get 16 or
32 MiB as needed. The device must report non-UMA on native Windows.
The previous 64 MiB policy stays intact. The default remains off and the
switch has no effect on shader or pipeline identity. Rebuilds still need
their normal warmup.

* Buffer descriptions, tile alignment, free maps, GPU fences, object
  lifetimes, upload heaps, card allocations and the committed resource
  fallback all stay the same.
* The first attempted growth claims one bit per pool, even on failure.
  Subsequent growth follows the ordinary policy. After a burst drains,
  the larger of two empty heaps wins.
* If both pools fit in their initial 8 MiB, the difference in allocated
  heap capacity is 240 MiB. If either bursts past 8 MiB it can instead
  consume an **extra** 8 MiB while both heaps live and incur an additional
  driver call. A 32 MiB first request can incur a 32 MiB excess per pool.
  Capacity, process private commit, GPU shared segment usage and
  physical residency measure different things. Do not add them.

## Checks

Run from a configured Windows Rust and MSVC shell. The ignored check
requires a discrete D3D12 adapter with at least 10 GiB of VRAM and a
fresh test process per policy. It places adjacent shared and readback
buffers, crosses the 8 MiB boundary, copies through a direct queue,
waits for completion, checks every byte and verifies spare reuse.

```powershell
cargo test --locked -p larp-gpu --lib heaps::
cargo test --locked -p larp-gpu --lib runtime_changes_reuse_entries_but_description_inputs_do_not
foreach ($mode in '0','1','1','0','0','1','1','0') {
    $env:LARP_COMPACT_PC_HEAPS = $mode
    cargo test --locked -p larp-gpu --lib heaps::placement_tests::pc_heap_d3d12_roundtrip -- --ignored --exact --nocapture --test-threads=1
}
Remove-Item Env:LARP_COMPACT_PC_HEAPS
```

For the gameplay comparison, keep `LARP_MEM_LOG=1` and collect the
`host buffer heap space` rows for both policies. Compare
`capacity_kib - free_kib` against capacity, `grows`, `empty_kib`
and `largest_kib` by kind through startup, warm gameplay, scene changes
and late-session returns. Sampling can miss short bursts. Use process
and system observations from `scripts/translation_memory.py` separately,
and match frame times, workload counts and visual checks across repeated
alternating runs. These checks cover a specific form of allocator overhead.
They cannot establish a native memory ratio.

## Hardware check on 15 December 2026

The Ryzen 7 9800X3D and GeForce RTX 5070 Ti (driver 621.24) passed 28
regular heap tests, the pipeline manifest identity test and eight separate
debug D3D12 processes in the order above. Each process copied and checked
8,454,143 bytes twice. All eight checks agreed on the heap capacities.

| Measure across both pools | Default | Compact |
| --- | ---: | ---: |
| Capacity at 8 MiB occupied per pool, MiB | 256 | 16 |
| Capacity with one more 64 KiB tile occupied per pool, MiB | 256 | 272 |
| Capacity after retiring the first batch and repeating it, MiB | 256 | 256 |
| Total successful heap creations across both pools per process | 2 | 4 |

The forced burst deliberately demonstrates where the policy loses. This
is a correctness and capacity check with no timing claim.

## Desktop observations and upload spare experiment

The unscored `warm02` launch at `c5a200b` used the Series X profile,
2560 × 1440 output, hardware ray tracing, frame generation off, GPU timing
and full-resolution captures. It overlapped compilation. Use only for
identifying candidate allocations. Eleven host memory reports fell between
the first and last right-stick commands (21:41:40 to 21:43:30 UTC).

| Pool | Allocated MiB | Occupied MiB, min–max | Entirely empty heaps, MiB | Creations by last sample |
| --- | ---: | ---: | ---: | ---: |
| Readback | 128 | 4.81–4.94 | 0 | 1 |
| Shared | 128 | 4.94–6.38 | 0 | 1 |
| Upload | 896 | 432.375–460.125 | 256 | 7 |

Occupancy was `capacity_kib - free_kib` divided by 1,024. An unsampled
burst or fragmentation can still force an additional 128 MiB heap,
particularly in the shared pool. Inspect the creation count on the
candidate even when all sampled occupancies are below 8 MiB. A separate
VRAM target is the 586–726 MiB of free space in streamed texture heaps.
Determine what fraction can be released without increasing placement cost.

Test `LARP_TRIM_UPLOAD_SPARE=1` independently of the compact first heaps.
On native Windows the normal once-per-second sweep may release the older
of two fully empty upload heaps after ten seconds of continuous inactivity.
The newer one must still have one span large enough for both 32 MiB chunks
of the normal background refill reserve. The allocator must allow growth.
Selection and removal happen under the same lock used for allocation,
which clears the idle timestamp. Driver destruction stays outside the lock.
The existing pressure and burst behavior otherwise remains in force.

Watch for `upload heaps: retired second cold spare`, new growth, reallocation
stalls and frame tails after returning to an active scene. A new burst
can erase all savings or delay a submission. Equal empty byte counts in
the baseline snapshots cannot prove they were the same idle heaps.

## Measuring potential render-target aliasing

For a separate diagnostic launch set both `LARP_MEM_LOG=1` and
`LARP_ALIAS_AUDIT=1`. The `alias pool demand projection` log compares
currently registered members of each reservation that have received a host
copy request. It leaves the sharing policy, actual heap placement and
commands unchanged. Avoid this diagnostic in scored timing runs. It takes
the membership lock on requests and periodically queries size estimates
from the driver after dropping that lock.

* `guest_bytes` sums the lengths of the observed guest resources.
  `unique_bytes` counts their physical byte union, including partial
  first and last pages. Unrequested objects, conflicting descriptions,
  incomplete page maps and failed size estimates stay outside both counts.
* `host_bytes` estimates separate D3D12 allocation sizes including castable
  formats. A request cannot establish successful creation or residency.
  Old generations, extra copies retained by descriptors, twin textures and
  windows outside buffers fall outside the model.
* `same_span_bytes` estimates the capacity difference from charging only
  the largest member among resources with identical ordered physical pages
  and identical first and last byte offsets. `same_desc_bytes` applies an
  additional exact description and cast list match. Both estimates exclude
  depth/stencil, R11G11B10_FLOAT and explicitly isolated formats, including
  casts. They overlap and must be read separately.
* Do not translate the projections directly into allocation rules. The
  placement map contains no per-submission evidence of a complete write,
  discard or clear, absence of outstanding GPU readers or valid queue
  barriers. The known water history issue involved even full-page overlaps.
  Collect ordered access and transition evidence for candidate members next.

Run `cargo test --locked -p larp-gpu --lib poolheap::` to check projections
against missing, repeated, reordered and partially overlapping pages as
well as existing alias restrictions. The desktop passed all 22 alias pool
tests, 30 regular heap tests including two upload sweep tests, and the
manifest identity test after the experiments were added. Gameplay evidence
for the new policies, including visual correctness, is still required.
