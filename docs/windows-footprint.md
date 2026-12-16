# Windows translation memory from archived runs

## Decision on 16 December 2026

The largest directly observed allocator slack is **488–669 MiB free in
streamed texture heaps**. The best supported intervention so far is the
[240 MiB readback and shared capacity reduction](windows-commit-map.md#compact-heap-experiment-15-december-2026).
These findings concern different memory segments. Neither establishes
additional memory relative to native. All four archived runs lack an
equivalent native process, per-allocation history and page ownership.
The minimum *proven recoverable* bytes on these plays is zero.

The new result for the [shared staging experiment](windows-staging-regions.md)
is a specific allocation threshold. On B01 only **0.625 MiB** less occupied
space at its sampled maximum would let four 128 MiB upload heaps hold the
observed bytes and a 64 MiB refill reserve under perfect packing. C02 needed
16.375 MiB less. X01 needed 60.125 MiB less. Measure the unsampled peaks and
actual free spans before expecting any whole heap to disappear.

## Reproduce offline

Use the archived folders. The analysis reads only logs, launch metadata
and CSVs, checks the recorded input digest and hashes the evidence in the
output. The launcher binary SHA-256 recorded by all four is
`74d13d56cb1d467480a4652068428240e7e76c9b243b221d746ad3dceaf22d0b`.
The adapter was the RTX 5070 Ti with driver 621.24. C01 and C02 are
instrumented runs with different planner and cache states. B01 is a
timing control. X01 includes full-resolution captures. Compare their
allocation ranges descriptively. No differences here estimate a switch
effect.

```powershell
$python = "$HOME\PuffinLab\venv\Scripts\python.exe"
$runs = "$HOME\PuffinLab\runs"
& $python -IB -m unittest discover -s scripts/tests -p test_translation_footprint.py -v
& $python -IB scripts/translation_footprint.py --gpu-utc-offset-minutes 0 --observations "$runs\C01" "$runs\C02" "$runs\B01" "$runs\X01"
```

The [analyzer](../scripts/translation_footprint.py) reuses the six-marker
route and telemetry readers. It requires clean completion, measured
intervals without reported draw losses, matching process IDs, a single
adapter series per play and complete groups of memory reports. It targets
the recorded 128 MiB card buffer and upload policies. It rejects incompatible
geometry. The [six focused tests](../scripts/tests/test_translation_footprint.py)
passed, including a direct enumeration of 4,096 three-heap layouts.

The interval includes the first right-stick command and excludes the
sixth. The 11 host reports per play describe individual instants roughly
ten seconds apart. Card buffer reports have a different cadence. Process
and adapter series run about once per second. The JSON includes each
series' longest gap and the signed offset of the closest in-route process
and adapter sample to each host report. Maximum absolute offsets were
532 and 797 ms respectively. No interpolated samples or sums of separate
peaks enter the calculations. All sizes below use MiB.

## Process, adapter and allocator views

Sample means rounded to the nearest MiB follow. Count pairs refer to
process / adapter readings. DXGI and tagged means use the 11 host rows.

| Play | Counts | Private commit | Working set | Whole adapter | DXGI local | Tagged card | DXGI nonlocal | Tagged PC |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| C01 | 108 / 109 | 22,231 | 11,130 | 10,733 | 8,402 | 7,105 | 1,336 | 1,092 |
| C02 | 109 / 109 | 21,743 | 10,647 | 10,698 | 8,383 | 7,044 | 1,273 | 1,094 |
| B01 | 108 / 108 | 21,553 | 10,704 | 10,570 | 8,238 | 6,878 | 1,321 | 1,039 |
| X01 | 109 / 109 | 21,759 | 10,582 | 10,827 | 8,491 | 7,051 | 1,451 | 1,167 |

* Windows private commit and working set cover the process. Working set
  can include shared memory. The whole adapter also serves other clients.
  Keep these observations independent. A previous [mapping study](windows-commit-map.md)
  found many charged write-combined pages outside the valid working-set
  sample. These four processes have no allocation walks. Subtracting
  local or nonlocal usage from private commit cannot recover a CPU-only
  total. No address group or physical residency can be inferred from size.
* [Host accounting](../crates/larp-gpu/src/hostmem.rs) assigns each tracked
  resource or heap piece to a purpose, then adds free space once. A shared
  write-back heap and upload and readback heaps all count on the PC side.
  The DXGI nonlocal segment includes more than the pool called shared.
  DXGI local minus tagged card ranged from 1,279 to 1,451. DXGI nonlocal
  minus tagged PC ranged from 177 to 285. Keep both differences unassigned.
  Timing, residency and untracked allocations all complicate attribution.
  The local difference is truncated after signed subtraction in the log.
  The nonlocal difference subtracts two separately floored readings.
* The analyzer checks the rounding remainder within each tagged total.
  With N reported nonzero pools plus free space, the sum of their displayed
  floors can be 0 to N MiB below the displayed total. No remainder gets
  called a driver allocation. The separate allocator lock samples PC heap
  free space slightly later. Its difference from tagged PC free space
  ranged from −12.1875 to +11.4375 for tagged minus allocator free.
  The two views cannot be reconciled to the byte. Attribute neither the
  discrepancy nor both views as extra memory.

## PC capacity and CPU retention

Each readback and shared heap held 128 MiB, with one creation each through
the last sample in all four plays. Occupied readback space was 4.625–4.875
and shared space 4.875–6.4375. They consumed real capacity despite being
mostly free. An 8 MiB first heap per kind fits these aggregate snapshots.
Alignment, fragmentation or bursts can force another full heap. The
[boundary test](windows-compact-heaps.md) demonstrates that regression.
The separately logged 19–22 MiB readback *purpose* includes resources
outside the readback heap kind.

| Play | Upload capacity | Occupied range | Free inside nonempty heaps | Two empty heaps out of 11 | Samples over 448 | Peak excess over 448 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| C01 | 768 | 416.625–460.125 | 79.375–223.375 | 5 | 3 | 12.125 |
| C02 | 768 | 416.375–464.375 | 51.875–191.625 | 9 | 4 | 16.375 |
| B01 | 768 | 416.375–448.625 | 63.375–223.625 | 6 | 4 | 0.625 |
| X01 | 896 | 448.375–508.125 | 131.875–191.625 | 11 | 11 | 60.125 |

The pool identity is capacity = occupied + free inside nonempty heaps +
empty heaps. Empty bytes are already included in free. Every sample had
at least one fully empty heap. The cumulative creation count did not rise
between first and last reports. Neither observation establishes the
identity or age of a spare.

For block size B, observed peak occupancy U and explicit reserve R, an
optimistic capacity floor is `B × ceil((U + R) / B)`. The upload model uses
the two 32 MiB free chunks sought by [the refill policy](../crates/larp-gpu/src/heaps.rs).
The allocator can temporarily run below this reserve. With that goal, the
floor is 640 MiB for all four plays. Their **observed capacity above this
floor** was 128, 128, 128 and 256 MiB respectively. Four heaps instead
would leave 448 MiB for occupied bytes. These are conditional bounds for
the sampled workload. A perfect repacker can split and relocate resources
that real D3D12 placements cannot. Spare trimming and region sharing seek
the same whole heaps. Do not add their separate projections.

The [shader table](../crates/larp-gpu/src/pipeline.rs) retained 188 MiB of
source containers in every sample, plus 6–10 MiB of counted DXIL.
The [idle mip read pool](../crates/larp-gpu/src/mips.rs) held 127–128 MiB
of separate CPU buffers. The sum of these three displayed floors was
321–326 MiB. Their logical sum can be less than 3 MiB greater due to
rounding. This excludes capacity beyond vector length, allocator overhead,
untracked host memory and live reads. It is not a working-set measure.
Hits / misses between first and last reports were 1,306 / 2, 1,339 / 3,
1,272 / 0 and 1,322 / 2. Test a smaller cache only with miss, read latency
and allocator pressure checks. A better CPU ownership target is the
immutable container store if late translation can be rehydrated by exact
content with replacement and fallback variants preserved.

The title's own write-combined allocator reported 1,242 handed out and
1,253–1,254 committed. These are guest allocations. Neither this metric
nor the separate device copy of a guest range identifies the CPU pages
backing the upload pools.

## Local storage and placement

| Play | Streamed free | Other tagged free | Kept mip subset | Tagged title copies | Geometry |
| --- | ---: | ---: | ---: | ---: | ---: |
| C01 | 586–669 | 296–323 | 371–509 | 1,219–1,253 | 760–768 |
| C02 | 542–631 | 319–343 | 388–506 | 1,220–1,237 | 728–744 |
| B01 | 488–610 | 259–291 | 385–499 | 1,219–1,237 | 672–684 |
| X01 | 543–635 | 290–318 | 397–506 | 1,219–1,237 | 760–772 |

The kept mips are part of occupied streamed storage. Even after their
last user leaves the cache, descriptors and in-flight commands can pin
them. The separately logged shadow counters include 491–493 of Taken
**within** 988–990 of owned copies. Count uploaded objects once outside
owned, giving 1,196–1,201 of combined logical shadow sizes after flooring.
The 21–55 gap between slab capacity and live slab placements describes
the same storage from another perspective. These counters cannot be added
to the tagged copy pool. The 174 MiB fed heap is a separate tagged card
pool. None of those representations can be declared redundant without
checking which resources an equivalent native workload requires.

**Card buffer geometry** gives a narrower bound than total free bytes.
At 21 separate allocator snapshots no ordinary card buffer heap was
empty. Each had size B = 128. If the largest free span has size L, some
heap has at most B − L occupied. With U occupied across N heaps the
sparsest also holds at most U / N. Let p be the smaller bound, rounded
down to the 64 KiB placement step. The two sparsest together hold at most
`p + floor_to_step((U − p) / (N − 1))`, since that expression increases
with p. This bounds occupied bytes only. It does not identify owners,
authorize moving mapped tiles or guarantee usable destination holes.

| Play | Samples | Capacity | Free | Largest span | Max upper bound on sparsest | Max upper bound on sparsest two | Capacity above floor, no reserve / one spare |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| C01 | 5 | 1,152 | 253.4375–262.875 | 113.5–116.5 | 14.5 | 124.5625 | 128 / 0 |
| C02 | 5 | 1,152 | 282.75–288.375 | 112–116.9375 | 16 | 122.0625 | 256 / 128 |
| B01 | 5 | 1,024 | 220.375–227.625 | 32.5–35.9375 | 95.5 | 196.625 | 128 / 0 |
| X01 | 6 | 1,152 | 252.25–271.125 | 117.375–118.75 | 10.625 | 121.3125 | 128 / 0 |

The ordinary return path can retain one empty card heap. Preserving a
full spare while returning another requires at least 256 MiB free. Only
C02 cleared that threshold at every sample. Changing allocation sizes or
grouping new placements by lifetime could reduce pinning without moving
live GPU addresses. The contrast between C02 and B01 makes a universal
128 MiB release claim untenable.

## What to collect in the next grouped experiment

1. Use the [streamed placement replay](windows-stream-replay.md)
   with real allocation and final release events, sizes, alignments and
   pool compatibility. The archived reports cannot reconstruct a legal
   lifetime schedule or free a block from a free-byte count.
2. For upload and card heaps retain anonymous heap generation IDs,
   placement class, absolute offsets, lengths, creation, last reference
   and return events. Record the contiguous completion horizon, sparse
   tile mappings, ownership and the two largest available upload chunks.
   Include close and producer holds. A count of bytes copied per frame
   cannot answer whether the same page was safely reusable.
3. Keep the compact-heap, upload-spare and staging-region policies
   independently selectable. Compare actual whole heaps, growth stalls,
   private commit, working set and both DXGI segments. For CPU attribution
   join allocator and mapping tags to a same-run commitment walk under
   the [unscored protocol](windows-commit-map.md). A native memory ratio
   still needs matched native resource lifetimes and rendering work.
