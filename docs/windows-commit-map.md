# Accounting for process commit on Windows

Across 170 samples from the 9800X3D warm-up `warm02`, the largest readings
were 22,625 MiB private commit and 11,318 MiB working set. The Windows
lifetime peak working-set counter reached 11,344 MiB. The last
report from Puffin's PC-side device pools was 1,269 MiB. These numbers
measure different things at different times. Subtraction cannot establish
translation overhead. In particular, committed pages need not be resident,
shared pages can contribute to the working set and D3D12 allocations can
also appear in Windows' process accounting.

## A single unscored sample

Run `scripts/translation_commit.py` once at an agreed input marker in an
**unscored** run. Windows memory queries can hold locks needed by the title.
Keep samples out of both arms of a scored comparison. Use 64-bit Python
3.10 or later on Windows 10 version 1607 or later.

```powershell
$python = "$HOME\PuffinLab\venv\Scripts\python.exe"
& $python -IB -m unittest discover -s scripts/tests -p "test_translation_commit*.py" -v
& $python -IB scripts/translation_commit.py "$HOME\PuffinLab\runs\<active-run>"
```

The lab layout has a staged `<arm>/puffin.exe` and a sibling
`runs/<active-run>/` directory. The latter must have a decimal `pid`
and a `run.json` with `run`, `arm`, launch `utc`, a `command` array
starting with the staged executable and `run` and containing `--execute`,
`exe_sha256` and `env.LARP_DATA_DIR` set to the run's `data` directory.
The tool rejects completed runs with `exit.json`. It checks the on-disk
executable hash, then the process image path and creation time against
the launch record (one second early to 120 seconds late to allow input
hashing). Run metadata is trusted local input. This is a safeguard against
sampling a stale or unrelated PID. It cannot authenticate the running code.

The sampler uses one handle with `PROCESS_QUERY_INFORMATION | SYNCHRONIZE`.
It never enumerates processes, reads target memory contents, requests VM
read/write access, changes a setting, injects code or suspends the game.
It writes a new `commit-<UTC>.json` containing aggregates, timestamps and
digests. No individual addresses, file names, paths, command lines, PID or
handles are exported. Exit 0 means the address walk finished without gaps,
1 means the saved report is partial, and 2 means validation or capture
failed. The walk stops starting new steps after five seconds or 131,072
steps. Each step uses one or two synchronous queries. A kernel call already
in progress can exceed the deadline.

## Audit the totals

1. `before` and `after` use Windows'
   [process counters](https://learn.microsoft.com/en-us/windows/win32/api/psapi/ns-psapi-process_memory_counters_ex2).
   Compare current private commit at both ends. Private working set and
   shared commit can be null on older systems. Keep them as separate series.
2. Each successful
   [region query](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-queryvirtualmemoryinformation)
   counts the entire allocation once and advances by its virtual length.
   The allocation's
   [commit charge](https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/ns-memoryapi-win32_memory_region_information)
   counts committed private pages or the charge for copy-on-write pages of
   a mapping. Two views of the same section can both have virtual size
   without a private charge. Never add the views' lengths to private commit.
   On failed region queries, `VirtualQueryEx` supplies only the distance to
   advance. Occupied ranges reached this way are marked skipped. An
   overlapping allocation or non-advancing result stops the walk.
3. Sum `groups[*].virtual_bytes`, `free_bytes`, `skipped_virtual_bytes`
   and `unvisited_virtual_bytes` to recover `limit_bytes`. Sum
   `groups[*].commit_bytes` to recover `region_commit_bytes`. The at most
   24 entries in `largest_groups_by_commit` break down the same groups by
   individual reservation size. `high_private_by_heap_size_bytes`
   separately reports the 8 MiB and 128 MiB reservations in
   `high/private`, which can fall below the ranking cutoff. Neither
   breakdown adds to the total. A missing field in an older report
   means unmeasured. A recorded zero only establishes absence in a
   complete walk.
4. Each endpoint's signed `residual_bytes` equals private process commit
   minus the region charge sum. Preserve a negative residual and inspect
   `private_drift_bytes`, query errors, elapsed time and coverage. A walk
   over a running title is not an atomic snapshot. A complete walk still
   permits churn and accounting outside these regions. Leave unexplained
   bytes unattributed.

### Optional working-set control

Add `--sample-wc` to the same command to test the relationship between
write-combined commit and process residency. After a complete walk, the
sampler draws up to 4,096 distinct virtual pages uniformly from each of
`high/private_wc` and `high/private`. It samples the concatenated ranges
by page count, so a large reservation gets proportionally more draws. The
second group provides a control. Both populations include reserved pages,
which can substantially depress the valid fraction. The output records a
fresh random seed per run and preserves counts without addresses.

The sampler submits at most two
[QueryWorkingSetEx](https://learn.microsoft.com/en-us/windows/win32/api/psapi/nf-psapi-queryworkingsetex)
batches. It rechecks each sampled allocation's base, extent, protection,
backing and commit charge after the query. Pages in changed allocations
are `unverified`. The sample has an additional one-second budget between
queries. Skips, a timeout or failed calls mark the sample partial and give
exit 1 even when the allocation walk itself finished. Identical metadata
cannot rule out replacement in the interval.

Within `wc_sample.groups`, verify that `valid + invalid + unverified`
equals `sampled_pages`. The
[shareable count](https://learn.microsoft.com/en-us/windows/win32/api/psapi/ns-psapi-psapi_working_set_ex_block)
is a subset of valid pages. Compare the valid fraction of all sampled
virtual pages with the corresponding commit fraction of virtual bytes.
Keep unverified pages visible as uncertainty. A page lacking the Windows
valid bit may be reserved, absent from the process working set, or part of
a device mapping with different accounting. These samples cannot identify
a graphics resource, establish CPU memory recoverability or measure
physical GPU residency.

`wc_sample.wc_by_allocation_bytes` partitions the same write-combined
observations by reservation size. Keys identify 4, 16, 32, 64 or 128 MiB
in bytes, with a separate `other` bucket for all remaining sizes. Sum
each count across buckets to reproduce its `high/private_wc` total. These
are subsets of the original sample. A bucket with very few draws cannot
establish the behavior of every allocation of that size.

## What the groups establish

`low` spans addresses below 1 TiB, the normal title range used by
`xmem::address_range`. `high` and `cross` distinguish allocations wholly
above or straddling the boundary. The title can explicitly request up to
46 address bits and Windows can place host allocations low. Backing type
comes from Windows. The suffix `_wc` describes initial write-combine
protection. The title's `XMemAllocatePhysicalPages` uses page-file sections,
including reserved sections for aliasing. Shared section commit cannot be
recovered by summing mapped lengths.

Use the size groups to choose the next experiment. For example, the old
`copystat::log_memory_map` associated 4 MiB allocations with shadow windows
and 0xfd0000-byte reservations with process heap segments. Modern
`shadow::window_mirror` can put windows on the card. Other 4 MiB users
include scratch chunks, geometry pieces and slabs. Compare same-marker
changes in these groups against the matching `hostmem` lines and an
isolated change to just one allocator. For a stronger ownership check,
tag known allocation ranges at creation and retire the tags with their
owners in a diagnostics build, then join ranges to charges in process.
Keep ambiguous or overlapping tags separate. Avoid assigning the remaining
high-address charge to the graphics driver by elimination.

This profile does not identify every allocator, measure VRAM residency,
or supply an equivalent native baseline. The [heap experiments](windows-compact-heaps.md)
are separate interventions to test against the same route.

## Offline comparison protocol

Use the same build with `LARP_MEM_LOG=1` for two unscored runs. Set
`LARP_COMPACT_PC_HEAPS=1` only on the compact arm. Launch the profiler
with `--sample-wc` six seconds after the first right-stick event on both
arms. The actual start can be slightly later due to binary hashing.
After both runs exit, compare the saved reports with

```powershell
$runs = "$HOME\PuffinLab\runs"
& $python -IB scripts/translation_commit_compare.py "$runs\<control>" "$runs\<compact>"
```

The offline tool checks clean completion, one complete walk per run,
arithmetic, the first marker segment, matching profiler and executable
digests, launch arguments, input and bindings hashes, recorded data and
runtime inventories, GPU model and driver, presence of GPM logging and
matching run environment after normalizing run paths and removing the
one policy flag. Partial page samples retain their status and counts.
The output reports signed changes in MiB and actual offsets from both
the input marker and the closest device log. A positive device offset
means the device reading came later. Review these offsets, allocation
churn, pipeline misses, draw counts, cache state and visual checkpoints
before interpreting differences. Launch metadata alone cannot verify
all of those conditions. Avoid assigning process-wide changes to the
policy on the strength of one pair.

## First desktop validation, 15 December 2026

One unscored `table01` capture with the probe build on the 9800X3D and
RTX 5070 Ti started its walk at 21:56:12.638581 UTC, 6.40 seconds after
the first right-stick event. The profiler then had no page sampler. The
report `commit-20261215T215612664748Z.json` has SHA-256
`df3e5336890cb1f20f2c65b9da83eaac3755c811446db2714f95bf48eafa6acb`.
It records the executable and profiler digests. The complete scan found
1,991 allocations and 351 free spans. Both virtual-space and commit sums
reconciled exactly within the report. Rounded figures follow.

| Allocation class | Commit MiB |
| --- | ---: |
| High private, write-combined | 9,812.79 |
| High private, other | 6,376.25 |
| Low private | 5,618.63 |
| Image mappings across both bands | 305.84 |
| Page-file and data-file views across both bands | 0.28 |
| Total regional charge | 22,113.79 |
| Process private commit before → after | 22,169.18 → 22,169.49 |
| Unassigned residual before → after | 55.39 → 55.70 |

Region charges accounted for 99.75% of the initial private commit. The
private working set was 10,564.98 MiB, total working set 10,998.39 MiB
and shared commit 308.51 MiB at the start. Of the high write-combined
charge, 97 reservations of 32 MiB accounted for 3,061.69 MiB, 18 of
128 MiB for 2,304 MiB and 19 of 64 MiB for 1,216 MiB. A separate card
memory line 2.60 seconds after the walk reported 8,301 MiB device-local
usage. The degree of overlap between GPU usage and CPU commit is unknown.
The first follow-up is to check working-set validity for the write-combined
group alongside a synchronized `LARP_MEM_LOG=1` run.

Six 1 GiB reservations accounted for 3,464.56 MiB of other high private
charge. This size matches the first arenas of the Rust global allocator
in `apps/larp/src/main.rs` and `libmimalloc-sys` 0.1.49's
`c_src/mimalloc/v3/src/options.c` and `arena.c`. Verify ownership with a
diagnostic allocator observation before targeting those bytes. Another
155 reservations of 15.8125 MiB accounted for 2,447.95 MiB. Only 450.04
MiB came from 4 MiB high private write-combined reservations. The older
multi-GiB window finding therefore does not directly carry over to this
run.

## Working-set validation on the same machine

The unscored `gpu01` probe used the same executable with a different
capture workload. The single scan started at 21:59:49.270192 UTC, 6.45 s
after the first right-stick event. The SHA-256 of
`commit-20261215T215949336736Z.json` is
`cc26e1ff9163a70767f31f3f35f2e99e341e925e8de8b4a2638609e27930832f`.
The full 40.1 ms walk accounted for 21,470.83 MiB of the initial
21,522.52 MiB private charge (99.76%). The following 25.8 ms page sample
was **partial** because some control allocations changed. Combined
private-commit drift was +3.125 MiB.

| High private group | Virtual MiB | Commit MiB | Valid | Invalid | Unverified |
| --- | ---: | ---: | ---: | ---: | ---: |
| Write-combined | 9,751.56 | 9,644.89 | 558 | 3,538 | 0 |
| Other (control) | 21,479.69 | 5,897.36 | 804 | 2,737 | 555 |

No verified valid page had the shareable bit set. The write-combined
group was 98.91% charged, while 13.62% of its sampled virtual pages were
valid. Multiplying 9,751.5625 MiB by 558/4,096 estimates 1,328.46 MiB
with valid working-set metadata. A Wilson 95% interval for the sample
proportion is roughly 12.61–14.71% under a static population assumption.
It omits run-to-run variation and mapping churn. The 8,316 MiB difference
between committed and estimated valid pages is close to the 8,306 MiB
card usage logged 4.72 seconds later. This is a reason to test overlap
with device allocations. The amount of reclaimable system RAM is unknown.
Do not compute a valid fraction for the control after dropping changed
pages. Their exclusion can bias the result.

### Comparing with device accounting

The unscored `stats01` run enabled `LARP_MEM_LOG=1` and GPU diagnostics
on the same probe build. At 22:03:20.059907 UTC (+6.35 s from the first
right-stick event) the 25.4 ms walk measured 21,850.78 MiB out of an
initial 21,896.90 MiB private commit (99.79%). Combined drift including
the 22.5 ms working-set sample was +15.11 MiB. The SHA-256 of
`commit-20261215T220320109367Z.json` is
`f10459e7bb3aba4c7742dfdb01097481ff94dbb2d503d389f0299abf378a52bd`.
The walk passed both accounting checks. The page sample was **partial**
with 24 unverified control pages. All 4,096 write-combined draws verified.

| High write-combined reservation size | Charge MiB | Valid / sampled pages |
| --- | ---: | ---: |
| 4 MiB | 450.16 | 33 / 203 |
| 16 MiB | 384.00 | 0 / 178 |
| 32 MiB | 2,887.52 | 151 / 1,178 |
| 64 MiB | 1,344.00 | 0 / 623 |
| 128 MiB | 1,920.00 | 274 / 830 |
| Other | 2,514.56 | 99 / 1,084 |
| All | 9,500.25 | 557 / 4,096 |

The write-combined estimate was 1,305.82 MiB valid (13.60% of 9,602.56
MiB virtual), leaving 8,194.43 MiB of the charge outside that estimate.
The closest device log at +2.88 s reported 8,431 MiB local and 1,378 MiB
shared, including 1,147 MiB of PC pools recorded by Puffin. The two
unscored runs show a similar distribution across charge and valid samples.
The changing workload, unsynchronized timing and absence of per-resource
tags preclude ownership or performance claims.

In all three scans two *ordinary* high private reservations of 128 MiB
accounted for 256 MiB. Check whether these sizes track readback and shared
heap capacities in an isolated compact-heap arm. The readback heap uses
the D3D12 readback type, the shared heap uses custom write-back memory,
and the upload heap has a different type. Compare each segment separately.
An expected 240 MiB capacity reduction in two CPU-visible heaps should
not be credited to both physical RAM and card-local usage.

## Compact heap experiment, 15 December 2026

The unscored visual captures `V02` (control) and `V03` (compact) passed
the offline comparison above. Both ran the Series X profile at 2560 × 1440
on the same probe with the same input, pipeline waits, memory logging and
capture settings. Both exited normally at six markers. The executable
SHA-256 was `698addc72f5f19a7be903e98286d7ca6ab7821c955f6a0768e325a901ce63a26`
and the sampler SHA-256 was
`315f82276bf5cd6eb0e404aa84811446dd06e37f9afee2b7eb3ba403c8f10a22`.

| Report | SHA-256 |
| --- | --- |
| V02, `commit-20261215T221336919768Z.json` | `eb2c7fdd860b768c5ca96856435b017123a089c79bb7781309f7d7d08ce3660e` |
| V03, `commit-20261215T221645959628Z.json` | `7cea0cdfa98687ee44367ceb09ef7733f017d2ea43867af4a40ae6c3ba202b56` |

The allocation walks began 6.692 and 6.098 seconds after the first
right-stick event. Each completed with zero gaps. The closest device
reports came 3.404 and 3.015 seconds later. The optional page samples
were partial. Of 4,096 draws per group, 16 and 5 write-combined draws
and 572 and 388 ordinary draws were unverified respectively.

| MiB | Control | Compact | Change |
| --- | ---: | ---: | ---: |
| Readback + shared heap capacity | 256 | 16 | −240 |
| Ordinary high private charge in 128 MiB reservations | 256 | 0 | −256 |
| Ordinary high private charge in 8 MiB reservations | 8.012 | 24.012 | +16 |
| PC pools reported by Puffin | 1,039 | 799 | −240 |
| DXGI shared | 1,336 | 1,086 | −250 |
| DXGI local | 8,271 | 8,372 | +101 |
| Private commit before the walk | 21,726.03 | 21,319.24 | −406.79 |
| Working set before the walk | 10,555.56 | 10,105.68 | −449.88 |
| Mean sampled private commit on route | 21,675.08 | 21,442.69 | −232.39 |
| Peak sampled private commit on route | 21,931 | 21,708 | −223 |

The two ordinary 128 MiB reservations disappeared, and the number of
ordinary 8 MiB reservations rose from two to four. The resulting **240 MiB
charge reduction in the two size classes** matched both the allocator
capacity change and the logged PC pool delta. Count it once. The rest of
the process also changed. For example, the six 1 GiB reservations fell
by 116.69 MiB and the 15.8125 MiB group by 55.81 MiB. The single-scan
total cannot isolate those changes from timing and workload variation.
The scans including optional sampling took 121.07 ms and 93.22 ms.
Exclude the runs from timing comparisons.

Both arms had ten device reports in the route. Readback occupancy peaked
at 4.8125 MiB in both, and shared occupancy at 6.4375 and 6.6875 MiB.
Each pool grew once including startup, with no additional heap observed.
Both held 768 MiB of upload capacity. A larger or fragmented workload
can grow out of an 8 MiB heap, adding a full-size heap as discussed in
the [placement tests](windows-compact-heaps.md). Keep the switch opt-in.

For the route-wide means and sampled maxima, each arm provided 108
one-second process readings between the first and sixth right-stick
events. Reproduce them with the route telemetry command below and inspect
`segments.Route.host`. The UTC offset was zero here.

```powershell
& $python -IB scripts/translation_commit_compare.py "$runs\V02" "$runs\V03"
& $python -IB scripts/translation_telemetry.py "$runs\V02" --gpu-utc-offset-minutes 0
& $python -IB scripts/translation_telemetry.py "$runs\V03" --gpu-utc-offset-minutes 0
```

Repeat in reversed order with a matched warm cache and a longer route.
Check the separate visual, draw completeness and stability evidence
before adoption. The pair cannot establish native memory overhead or a
speedup.
