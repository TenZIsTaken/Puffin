# What kept the graphics queue waiting?

## 2026-12-15 • offline study of C01 and C02

In C02 the seven busiest reporting windows by draws per frame took 8.016 ms/frame longer than the seven lightest. Marked graphics grew by 5.365 ms and gaps between lists by 2.652 ms. Of the latter increase, 1.563 ms overlapped deferred list translation and 0.571 ms overlapped the remainder of the incoming execute call. Time behind a copy wait on a submission already sent at least 1 ms in advance increased by just 0.017 ms. C01 showed the same direction. Times are rounded separately.

This points to two distinct investigations. The largest absolute cost remains work inside graphics lists. On the supply side, study when the first legal group could run while the rest of a submission is still being translated. A blanket change to how workers sleep lacks support in these traces.

Use these commands from the repository root with the private run store available.

```powershell
python -IB scripts/translation_supply.py "$HOME\PuffinLab\runs\C01"
python -IB scripts/translation_supply.py "$HOME\PuffinLab\runs\C02"
python -IB -m unittest discover -s scripts/tests -p test_translation_supply.py
```

The study uses existing files only. Both controls identify build `c5a200bb2360-lab-20261215221943`. C01 included the short upload gap experiment and a colder launch, C02 used the original planner after warming. Both used eight translation workers, early priority, largest-first selection, demand boosting and three-part send preparation with minimum weight 256. See the [journal](windows-native-journal.md) and [upload experiment](windows-short-gaps.md) for controls and the scored crossover. The instrumentation affects timing. No native comparison, gameplay speedup or change in production behavior is inferred here.

## Matched windows

Each row combines seven complete windows of roughly five seconds each. Rank separately within each play by mean draws per frame. Use frame weights within thirds. All durations are ms/frame. Deferred and remaining execute are subsets of unsent. CPU wait covers the entire deferred drain, including inline work. Copy lead covers a subset of sent time behind a copy wait.

| Run and draw third | Frames | Draws/frame | Interval | Marked | Gaps | Unsent | Deferred | Remaining execute | CPU wait | Sent | Copy lead ≥1 ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| C01 low | 1751 | 3962 | 20.193 | 16.164 | 4.029 | 2.538 | 0.909 | 0.632 | 4.376 | 0.913 | 0.456 |
| C01 middle | 1437 | 7862 | 24.682 | 19.148 | 5.535 | 3.802 | 1.546 | 0.903 | 7.244 | 1.066 | 0.452 |
| C01 high | 1272 | 10626 | 28.027 | 21.419 | 6.607 | 4.720 | 2.365 | 1.153 | 10.025 | 1.173 | 0.493 |
| C02 low | 1763 | 4031 | 20.085 | 15.998 | 4.089 | 2.500 | 0.810 | 0.635 | 4.133 | 0.954 | 0.465 |
| C02 middle | 1454 | 7815 | 24.469 | 19.112 | 5.355 | 3.541 | 1.367 | 0.905 | 7.198 | 1.081 | 0.473 |
| C02 high | 1264 | 10624 | 28.101 | 21.363 | 6.741 | 4.782 | 2.373 | 1.205 | 9.621 | 1.184 | 0.482 |

C02 averaged 5.248 ms between lists. Of this, 0.706 ms fell inside one submission, 1.060 ms after sending a different submission, and 3.481 ms before sending it. The unsent time comprised 1.432 ms deferred, 0.883 ms remaining execute, 0.486 ms before that call, and 0.680 ms unattributed. Removing the deferred portion of the single longest unsent interval from *every* window still leaves 1.362 ms/frame deferred across the route and 2.243 ms/frame in the heaviest third. These intervals recur. A few exceptional gaps alone cannot account for the signal.

The sent class includes work handed to the host driver, dispatch overhead and any unmarked work. The send sample precedes the actual host call. Lead is measured relative to the prior marked list's end. A copy fence on the queue does not establish that the copy was late. In C02, 0.473 of 0.805 ms behind copy waits occurred with ≥1 ms lead. The no-wait class alone had 0.175 of 0.255 ms with the same lead. Keep both categories in the next comparison.

### Occupancy and frame tails

The following percentages are the original device-wide GPM metrics, time-weighted over wholly contained samples. They include other queues and shared-device work. Counter names are as logged.

| Run and draw third | Samples | Coverage | GRAPHICS_UTIL | SM_UTIL | SM_OCCUPANCY | DRAM_BW_UTIL |
|---|---:|---:|---:|---:|---:|---:|
| C01 low | 132 | 94.4 | 83.23 | 55.93 | 14.15 | 12.07 |
| C01 middle | 135 | 96.3 | 80.46 | 54.08 | 12.59 | 10.79 |
| C01 high | 133 | 94.8 | 79.55 | 53.66 | 11.94 | 10.24 |
| C02 low | 133 | 94.9 | 83.62 | 56.01 | 14.23 | 12.11 |
| C02 middle | 134 | 95.3 | 81.90 | 54.73 | 12.72 | 10.99 |
| C02 high | 133 | 94.9 | 79.69 | 53.59 | 11.90 | 10.23 |

C02 list coverage fell from 79.7% of the average interval in the lightest third to 76.0% in the heaviest. Graphics and SM activity both declined while marked work per frame increased. The gap between those two counters remained around 26–28 percentage points. An earlier submission can address a queue gap. It cannot by itself explain the lower SM occupancy, distinguish shader latency from limited parallel work, or isolate the cost of translation inside a list. Keep pass-level investigation and [independent GPU replay](windows-gpu-statistics.md) alongside scheduling work.

| Run | Frames ≥33 ms | Other frames | Mean CPU wait ≥33 ms | Other CPU wait | Mean draws ≥33 ms | Other draws |
|---|---:|---:|---:|---:|---:|---:|
| C01 | 705 | 3755 | 16.071 | 5.191 | 15210 | 5600 |
| C02 | 708 | 3773 | 15.490 | 5.022 | 15157 | 5610 |

These are aggregate CPU timers per interval. Cumulative timers can overlap workers and the GPU. The hitch logger prints tenths of a millisecond, so the complementary means inherit rounding. The hitch threshold was 33,000 µs, distinct from the strict 30 Hz budget count. Neither the graphics spans nor GPM supply per-hitch attribution. Draw rate, game state, time progression and CPU work co-vary during this route. These observations cannot establish the direction of causation or predict a percentile improvement.

### Measurement checks and limitations

* Pair each ordered present sequence with its frame budget, split of unsent intervals, card report and sent distribution. Require ordered timestamps in the same 50 ms reporting burst, matching frame counts, contiguous IDs, no drops or skips in retained windows, ordered hitch durations matching the original microseconds, and route coverage by both UTC and present anchors. Require all graphics gap categories to reconcile within rounding. Reject omitted required rows, a nonzero printed rate of missed marks, reported compute work or wait classes outside these captures' two classes. Small losses can round to zero. Reject an invalidated run.
* Each GPU report contains landed spans. The CPU budget covers samples collected at presents. These describe roughly the same period and can differ at boundaries. The complete C02 windows give 6.676 ms/frame in the CPU drain, including 1.596 ms inline and 5.036 ms sleeping. The broader busy-report value in the journal uses a different cohort. Comparing 1.432 ms of deferred overlap with 6.676 ms of CPU drain yields a ratio of 21.4%. It is unsafe to deduct the rest from frame time.
* Even if all covered spans matched exactly, let D be total drain, S sleeping and O observed overlap in one window. The sleep component of O could range from `max(0, O − (D − S))` to `min(S, O)`. Applying that model per window then weighting gives **0.021–1.432 ms/frame** for C02 and **0.011–1.530** for C01. The CPU and GPU boundary differences and calibration uncertainty make this a sensitivity study only. In C02, 16 µs times the number of attributable gaps per frame gives a rounding scale of 0.0185 ms/frame before GPU tick and clock errors. See [unsent intervals](windows-unsent-intervals.md). Inferring sleeper behavior from the lower endpoint would be unreliable.
* GPM timestamps must have UTC offsets and intervals must be disjoint. Require at least 80% coverage per window. Weight percentages by sample duration. No interpolation or joining to individual draws. Send preparation has its own reporting clock. Keep only consecutive reports wholly inside the route, separately from the card windows.

## Change the point at which a group becomes eligible

The current path already splits large immediate submissions. In 21 independent-clock C02 reports, it split 20,955 of 37,264 calls over 4,429 frames, sending 8.60 groups/frame before their call's last group. C01 split 20,828 of 37,149 calls over 4,411 frames with 8.59 early groups/frame. Planning averaged 0.201 and 0.198 ms/frame respectively. The existing advance statistic sums overlapping differences from the last send and cannot measure recovered GPU time.

In [queue.rs](../crates/larp-gpu/src/queue.rs), `execute_now` waits for [thin_submitted](../crates/larp-gpu/src/list/thin.rs) to resolve all slots before `submit_cut`. The submitter promotes required recordings and translates queued work inline. Only after every recording has finished can [sendprep](../crates/larp-gpu/src/host/sendprep.rs) inspect the entire batch, validate its cuts under the ordering locks and issue groups in order. Speeding up a noncritical recording can therefore have no visible effect.

**Candidate architecture.** Publish a bounded, immutable dependency description for each sealed recording and track the longest contiguous ready prefix in original order. Separate completion of translation from proof that a cut is legal. Begin with the same groups as the current planner. A suffix still translating must provide an independently conservative description of every effect relevant to the cut before *any* early send. An earlier frame's successful plan alone cannot prove this.

1. Start with a shadow calculation. Record the full submission ID, ordinal of each group, time all its slots became ready, time a safe cut could be proven, preparation duration, actual send, outstanding queue dependencies and landed timestamp range. Use a bounded ring with full-ID validation, no resource pointers, no waits or forced readbacks, and explicit missing and overflow accounting. Join to the existing late-recording report. Neither C01 nor C02 contains even the newer `LARP_THIN_GAPS` fields. They cannot say how often the late recording belongs to a suffix.
2. Restrict early execution to proven, immediate, unheld graphics work. Reject repeated or missing lists, setup synchronization in the suffix, unknown title writes, opaque runs, copyback obligations, readback, waits, unsupported resource aliasing, alternate submitters and cross-queue cases without a full proof. Cover refresh ownership, fills, host reads, copies, shader writes, row-pitched backs and texture writes. Rebind all current ranges and in-flight aliases using live ownership under the original order constraints. Reject stale generations. A speculative estimate can influence CPU scheduling only.
3. Keep every group's place relative to signals, waits, other submissions and queue drains. The existing code holds title-queue and host submission locks while sending ready groups. Waiting for deferred workers under those locks risks deadlock. A reservation must preserve the whole batch's ordering while allowing those workers to progress without either lock. Prove liveness, including reset, teardown and synchronous fallback. Keep descriptor slots, detached lists, retirements and resource lifetimes on the original flight path. If any of this is unknown, keep the existing whole-drain path. An already-issued group cannot be rolled back.
4. If proof arrives too late or the head is usually the straggler, move only pure structural work earlier. Compile immutable per-list read/write operations at recording close, reserving dynamic alias resolution, final validation, guest data reads and every side effect for the original locked submit path. Reuse the [dependency plan](windows-dependency-plan.md) where applicable. Preserve the full barrier. The measured planner itself is small. Prioritize removing repeated translation from the last recording when that dominates, using the [command plans](windows-command-plans.md).

### Why a shadow calculation comes first

The six focused Python tests include an ordered two-group counterexample. The original queue is busy through 6 ms. Each group takes 1 ms of CPU preparation followed by 4 ms of GPU work. Current full-drain behavior sends at 11 and 12 ms, starts at 11 and 15 ms, and finishes at 19 ms for **both** possible readiness orders. Assume a complete proof at time zero, unchanged release times and zero guard cost.

| Group-ready times | Full-drain finish | Early finish | Unsent before → after |
|---|---:|---:|---:|
| 2, 10 | 19 | 15 | 5 → 1 |
| 10, 2 | 19 | 19 | 5 → 5 |
| 2, 10 with first fence ready at 12 | 20 | 20 | 5 → 0 |

In the last case the gap simply moves behind the send. The example preserves all work and group order. It abstracts away changing worker contention, dynamic cut selection and driver cost. A positive guard cost can make the second case slower. These are synthetic times, useful for falsifying a scheduling inference from aggregate gaps.

### Retrospective prefix timing

On native Windows with `replay` and without `diagnostics`, set `LARP_CARD_TIMES=lists` and `LARP_PREFIX_TIMES=1` for a combined diagnostic. Leave deferred lists and live send-as-prepared splits enabled. Disable submit-ahead. Avoid these extra clocks in all scored runs. The observer does not change a cut, release a lock early, submit work, wait for a query or request a new timestamp. It adds per-recording timing, per-call bookkeeping and a scan of landed ranges. Expect observer cost.

The [recording side](../crates/larp-gpu/src/list/thin/prefix.rs) samples the translator just after publication. A submitter that sees completion first supplies an upper bound. Direct lists count from entry. Pre-existing completions retain the raw time. An incomplete, ambiguous, resubmitted or oversized batch has no partial map. The [submission side](../crates/larp-gpu/src/host/sendprep/prefix.rs) deterministically samples about one in 64 live graphics splits after the ordinary dependency proof and backlog checks. It keeps at most 128 calls of two or three groups each, with full submission IDs. It tries the lock without waiting, counts losses and expires unmatched samples after three report periods. Landed timestamps only cover the spans observed by the time all groups appear. They can miss a leading span, the tail of a group or other work on the same queue.

Each `graphics split readiness v1` header records split sequence, presentation counter at proof, drain entry and finish, proof observation and GPU frequency. Each row records exclusive list end, latest ready time in that group, worker, inline, direct and upper-bound counts, host submit entry, time after clock calibration, sent callback, full submission ID, fence, calibrated GPU tick, preceding wait mask, blocked flag, previous GPU coverage, first and last marked GPU ticks and time before calibration. CPU times are monotonic microseconds. Coverage lines carry cumulative counters plus pending calls. Do not estimate the uncaptured population from the matches.

Run `python -IB scripts/translation_prefix_replay.py PRIVATE_RUN --guard-us 16 --details`. The [reader](../scripts/translation_prefix_replay.py) checks joins, ordering, sample selection, counters, clocks and group coverage. It intersects the observed uncovered pre-send interval with the time after **every** list in a prefix was ready. The full calibration bracket and a configurable per-edge margin shrink that estimate. Check sensitivity to the margin and the subsets with no waits, preparation stalls or upper bounds. Keep route and loading intervals separate when interpreting the detailed records. An interval can include unmarked work. Even a long interval does not establish that an earlier cut would have been legal or beneficial.

At the next substantial experiment, inspect the records alongside CPU costs, marked GPU work, queue waits, frame completion and dropped work. An earlier-send design must first discharge the independent proof and progress requirements above. Require independent output checks and the controlled gameplay comparisons in the [goal](windows-native-goal.md).
