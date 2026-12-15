# Windows translation performance

The [follow-up study](windows-cost-study.md) separates full and warm replay,
measures concurrent shader cleanup, and covers the next draw, command-list
and texture changes.

## Frame budget

At 30 presented frames per second a frame has 33.33 ms. A Windows run on
an i5-12450H, 16 GiB RAM and a 6 GiB RTX 4050 Laptop GPU averaged 40.04 ms
over 6,633 busy frames before this translation pass. That leaves 6.71 ms
to recover on average. Long frames need separate attention.

The reference used Series S, 1280 × 720 input, DLSS Quality at 1920 × 1080,
30 FPS, frame generation off and a 1,280 MiB streaming target. These describe
the measurement. The code changes work independently of this preset.

| Observation before this pass | What to investigate |
| --- | --- |
| 5,362 startup pipelines, 901.1 s, no memory throttle | Measure cold compilation separately from warm gameplay. Check both commit and physical headroom. |
| 80 busy hitches, one positive pipeline wait | First-use compilation explains few direct waits in this run. Check indirect CPU contention separately. |
| 8,638 draws per frame, 14.40 ms average preparation | Look for repeated work per binding, list and texture. Preparation may overlap other work. |
| Median hitch preparation 23.6 ms, deferred-list processing 8.4 ms | Trace worker completion and inline translation in `list/thin.rs`. The latter counter includes useful work on the submitter. |
| 0.429 ms per frame for planning in windows with splits | Keep early submission and dependency validation. Even eliminating this cost cannot recover the whole gap. |
| 22.9% of video memory samples at or above budget after DLSS started | Measure residency and texture churn in the same scenes. The log counted 145,672 texture placements and 103,581 kept-texture drops across 38 host memory intervals. |

These timers include nested or parallel work. Adding them would overstate
wall time. The GPU wait counter covers particular synchronization points.
It cannot tell us how long shaders ran or whether the GPU was idle.

## Work removed

* **Buffer translation.** `shadow.rs` now resolves a buffer and its valid
  address span in one lookup. A cold miss no longer walks the registered
  buffer tree twice before resolving a loose window. The thread-local
  cache checks one generation for all entries, including when a writer
  intervenes before insertion. Reclassifiable objects retain exact bounds.
* **Draw recording.** `draw.rs` stores 16 bytes per cached root parameter
  on x64, down from 168, plus shared constant storage per bind point.
  Switching signatures invalidates entries by generation. Partial updates,
  forgotten values and compute/graphics isolation still matter. A synthetic
  test with frequent signature changes benefited more than tests with
  long-lived signatures. The latter sometimes cost a few percent more.
* **Queue submission.** `list.rs` and `host/sendprep.rs` iterate host
  lists directly, collect aliased writes once and skip indexing read
  ranges when the remaining lists have no title writes. Check the
  order and dependency counters on every comparison.
* **Texture streaming.** `mips.rs` packs CPU uploads once, reuses scratch
  space and borrows complete layouts. Retained mip sizes only need driver
  queries for diagnostics. `cardmem.rs` skips querying allocator growth
  when the last budget sample already rules out the allocation.
* **Uploads.** `heapfeed.rs` and `staging.rs` account for merged cuts in
  one operation. A dormant upload shard can release its current 16 MiB
  arena after five seconds of observed inactivity following completion of
  all writes and fences. A new cut resets the timer. Eight dormant shards
  could release 128 MiB of arena capacity. Actual residency and savings
  depend on activity and driver allocation. Watch for reallocation stalls
  when returning to a busy area.

## Compare builds

Use one adapter, driver, power mode, game build, save, route, camera and
graphics profile. Keep the same compiler flags. Warm the same route on each
build before timing, then alternate the builds over several runs. Keep
the pipeline and shader caches intact. Include scene transitions and
check the [visual regression procedure](visual-regression.md).

```powershell
python -B scripts/translation_stats.py before.log after.log
```

The script separates sessions in a combined launcher log. Use `--last 1`
to select the last measured session per file. The default threshold selects windows averaging
at least 1,000 draws per frame and hitches individually meeting that draw
count. Their boundaries may differ. FPS uses total frames divided by elapsed
time. The median of window p99s describes typical tail behavior across
windows. It is not a whole-run percentile. Compare similar draw counts and
durations. Check absolute hitch counts, their rate per minute, missing
pipelines and all ordering counters before interpreting speed changes.

## Remaining measurements

1. Compare timings for the same graphics and compute passes with GPU
   timestamps, including ray tracing, upscaling and presentation. Use the
   [GPU replay checks](gpu-replay.md) for supported passes. A short sample
   of high GPU utilization cannot attribute costs to individual passes.
2. For slow submissions, separate deferred-list inline work, sleep and
   unfinished workers from CPU preparation. Profile descriptor decoding
   with [CPU replay](cpu-replay.md) on identical inputs.
3. Correlate texture placement bursts and memory budget crossings with
   the same frame intervals. Check upload heap reuse and avoid retaining
   unbounded resources to hide churn.
4. Compare process private commit, resident working set, system commit
   headroom, dedicated video memory and shared GPU memory individually.
   Windows may back several views with the same storage. The console
   shares a physical memory pool across processors, while Puffin can
   need a title mapping, host resources and transient upload or readback
   storage for different lifetimes. Summing these counters double counts
   memory. Treat pressure as a separate constraint from execution time.
