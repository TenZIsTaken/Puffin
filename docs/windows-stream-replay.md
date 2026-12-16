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

## Comparing physical layouts without a title process

Use [the placement reader](../scripts/translation_stream_placement.py) and the [D3D12MA replay](../scripts/native/stream/replay.cpp). Build locally in an empty lab folder using a Visual Studio x64 developer shell. The helper uses WARP, creates genuine D3D12 heaps and suballocates memory. No draws, resource initialization or hardware queue measurements are involved.

```powershell
$root = (Get-Location).Path
$cpp = Join-Path $root 'scripts\native\stream\replay.cpp'
$ma = Join-Path $root 'crates\larp-gpu\d3d12ma'
$lab = Join-Path $HOME 'PuffinLab'
$bin = Join-Path $lab 'tests\placement-rebuild'
New-Item -ItemType Directory -Path $bin -ErrorAction Stop
Push-Location $bin
try {
    cl.exe /nologo /std:c++20 /utf-8 /EHsc /O2 /MD /D_DISABLE_CONSTEXPR_MUTEX_CONSTRUCTOR /I"$ma" /Fe"stream.exe" $cpp "$ma\D3D12MemAlloc.cpp" /link d3d12.lib dxgi.lib dxguid.lib
    if ($LASTEXITCODE) { throw 'allocator build failed' }
} finally { Pop-Location }
$env:PUFFIN_STREAM_EXE = Join-Path $bin 'stream.exe'
& "$lab\venv\Scripts\python.exe" -IB -m unittest discover -s scripts/tests -p 'test_translation_stream*.py'
& "$lab\venv\Scripts\python.exe" -IB scripts/translation_stream_placement.py "$lab\runs\Discovery01\stream.bin" --helper $env:PUFFIN_STREAM_EXE
```

The Python reader verifies the entire trace and sends only requests, final releases and checkpoints through the final census. It rejects relocations and cancelled requests in that interval. The helper orders requests at begin and releases at final retirement. This serialization can differ from the actual interleaving. It checks every placement against the live intervals on its particular physical heap, validates pool and allocator charges at each checkpoint, accounts dedicated bytes separately and checks for leaks after teardown. Its results are compared with an independent best-fit and bit-occupancy model. Heap growth counts at checkpoints are lower bounds. A higher rate of heap creation can hurt frame tails.

On native Windows replay builds without diagnostics, `LARP_STREAM_UNIFIED` selects the following experiments. The ordinary path leaves the variable unset. All three leave the request size, dedicated threshold, descriptors, 4 KiB pool, render targets, lifetime and mandatory uploads unchanged. The physical pool remains the authority for release and relocation. Smaller top blocks below 64 MiB keep the original policy.

* `1` uses one physical pool for eligible 64 KiB-aligned non-target requests up to 16 MiB.
* `large` shares the pool only above 1 MiB.
* `separate64` retains the five classes. Only a 128 MiB top block changes the extra-large pool's block from 128 to 64 MiB. This layout writes `PFSTRM02`, which has identical record framing and the different pool 4 size. Existing captures use `PFSTRM01`. The reader checks the recorded physical pool and reconstructs nominal request classes for alternate layouts.

### 16 December 2026 • decision

The invalid Discovery01 run provides a **startup-only** fixture. Its 387 censuses covered 15,701 creations, 47 final releases and 15,654 held allocations. The control on WARP matched measured capacity at every census. All four D3D12MA runs agreed with the independent placement model at every census on this input. Each candidate used less capacity at 377 checkpoints, tied at ten, and ended with five blocks. Files are in `tests/placements-04` under the private lab. Input SHA-256 `874b26cebeb26d0b4b7af0604c9cfa6715d19d81efbef969b667a16a849fefd4`.

| Layout | Startup peak MiB | 1 MiB survivors, final MiB | 2 MiB survivors, final MiB | Nine 13 MiB requests, final MiB |
| --- | ---: | ---: | ---: | ---: |
| Original | 320 | 192 | 192 | 128 |
| All eligible | 256 | 384 | 384 | 192 |
| Above 1 MiB | 256 | 128 | 384 | 192 |
| Separate 64 MiB XL | 256 | 128 | 128 | 192 |

The last three columns use [constructed adversarial schedules](../scripts/tests/test_translation_stream_placement.py). In each survivor case, six 64 MiB batches each have one persistent texture after all transient requests retire. A single survivor can strand a whole block. The final case leaves 12 MiB after every four 13 MiB requests in a 64 MiB block. Larger blocks fit all nine at once.

Leave all three policies off for the next lifetime capture. Compare them on real matched gameplay with representative allocation churn, pressure, resolution, full mip selection, and release patterns. Require a separate held-out workload, device memory counters and CPU and frame tails before adoption. None of these layout comparisons estimates the difference from a native game.

### Longer serialized trace on 16 December

Discovery02 failed its unrelated grading capture. It remains excluded as a combined diagnostic. The self-contained allocation stream passed hash, record, release and occupancy checks to its last census with zero excluded tail rows. Use all 726 samples over 183.33 seconds including startup, without attributing windows to gameplay. The 47,712 recorded allocations include 18,119 releases. The workload digest is `81b2e7f442e35210b4eb852545bfb15010473ec04f8cf794ec0df8b8bc423b4d`. See `variants/render03/Discovery02-analysis/warp-01.json` for the independent serialized WARP result. No title commands ran in this replay.

| D3D12MA policy | Peak MiB | Time-weighted mean MiB | Final MiB | Samples below control |
| --- | ---: | ---: | ---: | ---: |
| Original | 1952 | 1573.32 | 1856 | 0 |
| Share standard | 1824 | 1502.50 | 1792 | 697 |
| Share large | 1920 | 1569.41 | 1856 | 153 |
| Separate 64 MiB XL | 1952 | 1514.66 | 1792 | 667 |

The ordinary allocator matched all 726 recorded capacities. The independent Python best-fit model matched only 175 of them. Sharing standard requests never exceeded the control in this trace. The peak fell by 128 MiB. The largest simultaneous difference was 192 MiB. Each of these measures concerns heap sizes only. Preserve the adverse examples above.

The additional [paired growth model](../scripts/translation_stream_pairs.py) reserves a smaller first heap for each class, buying the remaining capacity on demand. Run `python -IB scripts/translation_stream_pairs.py PATH_TO_STREAM` with the same files. The first variant (`--round-mixed`) spent 250.94 MiB peak on the startup-only Discovery01 stream. Preserving residual space in mixed-size classes cut this to 223.5 MiB. The control used 320 MiB. Extra allocations and sparse survivors are risks. One 15 MiB request and seven 16 MiB requests increased peak from 128 to 160 MiB.

On the longer stream paired growth used 57 pooled creations against 35 for the independent class model. It ended with 1947.31 MiB, up from 1920 in that model and 1856 recorded. Its mean was 1625.19 MiB. Defer this design. A more promising direction is to reduce stranded free space in heaps with a few long-lived allocations. The recorded final holes are 538.06 MiB across nonempty heaps. Address lifetime separation and relocation safety before considering more aggressive growth policies.

### Online lifetime and pressure decision, 16 December

[Four explicit heap policies](../scripts/native/stream/cohorts.hpp) use the original chronological allocation events up through the last census, without reading future lifetimes. They reuse the oldest fitting heap and lowest available aligned range and can retain a spare. The two triggers for small heaps are recent retirement of a matching size and at least 1 GiB of live eligible allocations. The combined policy uses either. Only eligible 64 KiB requests change. The [independent verifier](../scripts/translation_stream_cohorts.py) tracks occupancy in bits, compares every physical checkpoint and checks placements and retirement order with a rolling fingerprint. WARP runs all original D3D12MA controls first. The earlier control output SHA-256 must remain 447a39e208ee329579185142a89967baec3dcadde98b44152aca4cae5dd1bd21 on Discovery02. Preserve the prior redirection to a private build directory. In that directory run the additional build with the same absolute variables defined above.

```powershell
cl.exe /nologo /std:c++20 /utf-8 /EHsc /O2 /MD /D_DISABLE_CONSTEXPR_MUTEX_CONSTRUCTOR /DPUFFIN_STREAM_COHORTS=1 /I"$ma" /Fe"cohorts.exe" $cpp "$ma\D3D12MemAlloc.cpp" /link d3d12.lib dxgi.lib dxguid.lib
if ($LASTEXITCODE) { throw 'build' }
python -IB "$root/scripts/translation_stream_cohorts.py" "$HOME/PuffinLab/runs/Discovery02/stream.bin" --helper ./cohorts.exe --sha256 81b2e7f442e35210b4eb852545bfb15010473ec04f8cf794ec0df8b8bc423b4d
```

The physical replay retained all 726 checkpoints. The table includes actual fixed classes in capacity totals. Counts concern only eligible heap creations. Discovery02 remains excluded from gameplay comparisons.

| Layout | Peak MiB | Time-weighted mean MiB | Final MiB | Creations | Final heaps |
| --- | ---: | ---: | ---: | ---: | ---: |
| Fixed 64 MiB | 1856 | 1550.237 | 1856 | 23 | 23 |
| Recent release | 1846.125 | 1542.574 | 1846.125 | 30 | 29 |
| High water | 1819 | 1370.103 | 1593.688 | 72 | 36 |
| Combined | 1818.875 | 1365.348 | 1587 | 79 | 42 |

tests/cohorts-01/result-01.json SHA-256 d9c67bb56326d792a4b120df586c584d51c82487d9d802124750df6e603fdd0c. Combined reduced reserved bytes versus shared standard at 600 checkpoints and tied at 126. It used 137.15 MiB less on average but saved only 5.125 MiB at peak. High water came within 0.125 MiB of that peak with seven fewer eligible creations. At high water, twelve 5 MiB resources and another 3 MiB can cost 66 MiB across 13 heaps when one 64 MiB heap suffices. Keep this adverse case. Time to create heaps, residency costs, whole-process memory and frame tails on the hardware remain unknown. Carry the frozen policies forward to an independent trace before considering an allocator change.

## Explicit pages on Windows

The frozen held-out input from Discovery03 yielded peak, time-weighted mean and final reservations of 2,034.375, 1,386.713 and 1,627.938 MiB for high water, versus 2,080, 1,699.486 and 2,048 MiB for shared standard. There were 109 eligible page creations versus 27 for fixed explicit pages. The experiment remained smaller at 596 checkpoints and tied at 134. The input covers an excluded diagnostic. These are offline placement results only.

Set `LARP_STREAM_UNIFIED=high_water` on native Windows with the 128 MiB streaming policy to try [the implementation](../crates/larp-gpu/d3d12ma/water.hpp). Ordinary single-sample, non-target textures with 64 KiB alignment and up to 16 MiB qualify. Fill gaps first. Below 1 GiB of live eligible allocations, grow by 64 MiB. At or above it, choose as many complete pieces as fit in 8 MiB, or one larger piece. Keep at most one empty page. The final COM reference owns each occupied range. At most 256 published pages and 4 GiB of explicit page capacity can coexist. Fixed pools and dedicated placements are outside that cap. The allocator retains mandatory growth and fixed fallback. The existing budget probe uses the conservative fixed block size.

A growth mutex protects the miss path. Occupancy can change while the driver creates a heap. Trace operations 10 and 11 in PFSTRM03 publish and disown pages under the occupancy lock. These events bound published ownership. They cannot establish on-device residency or the exact occupancy at the earlier decision. Trace class 6 denotes an explicit page placement and bit 63 tags page identifiers. Existing fixed classes keep their numbering and the fixed-layout replay refuses this new format. Use [the stream reader](../scripts/translation_stream_replay.py) to validate actual physical intervals, reference lifetimes and checkpoints. The native WARP unit test emits a trace with two synthetic bookends. Use event peak for that test. Its times do not represent allocator latency.

With an isolated SDK shell and the private lab, use a fresh output path. The ignored test reserves over 1 GiB through the software device and never dispatches a game command.

```powershell
$env:LARP_TEST_WATER_TRACE = "$HOME\PuffinLab\tests\water-repro.bin"
cargo test --locked -p larp-gpu --lib --features replay -- texheap::high_water_test::high_water_tracks_reservations_until_the_last_com_reference --ignored --exact --nocapture --test-threads=1
if ($LASTEXITCODE) { throw "WARP failed" }
python -IB scripts/translation_stream_replay.py $env:LARP_TEST_WATER_TRACE
```

Compaction checks the available contiguous gaps on eligible fuller pages. A destination must be both denser and hold strictly more absolute live bytes. Count a destination's holes only once. The priority hint uses a conservative fit test. Actual relocations recheck under lock. The validation in water-test-04 also requires zero hints for the blocked layout, one precise 2 MiB move after final release and no hint after reuse. Physical GPU residency, driver stalls, memory pressure, maintained detail and frame tails remain open.
