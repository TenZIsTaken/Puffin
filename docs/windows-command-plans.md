# Reusable deferred setter plans on Windows

## Hypothesis

The desktop C02 run attributed 1.43 ms per observed frame of unsent GPU gaps to overlap with deferred translation. The existing interpreter already shares one state lock across consecutive setters. Repeatedly decoding variable-length commands and dispatching each setter inside that lock is a candidate cost. C02 measured neither that part of the interval nor the frequency of repeated setter runs.

## Experiment

The implementation lives in `crates/larp-gpu/src/list/thin/plans.rs`. Use a `replay` build without `diagnostics` and the deferred list path. Set `LARP_THIN_PLANS=1` to opt in. Leave it unset for the control. Keep other experimental paths, warm caches, worker count, settings and input fixed.

With `LARP_SUBMIT_TIMINGS=1`, every 120 frames the runtime reports runs, total setters, setters handled by a guarded plan, setters in fused spans, guard misses and plans compiled or replaced. `fused` is a subset of `planned`. Counters publish at chunk completion, so a chunk can cross a reporting boundary. A shorter run or early command boundary can register a miss. Compare recording time and unsent intervals on matched runs, followed by intervals with counters off. High coverage alone cannot establish a speedup.

## Execution and limits

* The worker learns from the ordinary execution of at least three setters. Each participating thread has 32 direct-mapped plans, each covering up to 16 setters, under 9 KiB total cache storage per thread. Longer tails use the interpreter. Nested translation and TLS teardown use the original path.
* Each homogeneous span of table, view or constant setters dispatches to a typed loop. Guards check the next header, packed slot and mode, and applicable offset or count. The loop reads addresses, sizes, handles, layout information and constants from the current recording. Cached metadata never owns resources or records payload pointers.
* A failed guard leaves the next command untouched. Already applied setters stay applied exactly once. The interpreter handles the suffix in order under the same lock. Index, vertex and quad setters retain their existing handlers. Draws, uploads, barriers, resets, closes, external calls, ownership and the abandonment check every 64 calls keep their existing boundaries.
* Cache lookups, guards and retraining can outweigh the dispatch savings, especially for mixed or short runs. This phase does not optimize descriptor resolution, host root arguments, PSOs or GPU execution. [Graphics root replay](graphics-root-replay.md) exercises a different boundary. The first synthetic GPU check failed at bind zero. After assigning each draw a separate aligned output UAV address, the offscreen fixture passed all 32 synthetic checkpoints in both paths.

## Verification status

The plan is experimental. All three tests under `list::thin::plans::tests` passed in the 21-test combined run on 2026-12-15 (`tests/plan-integration-01.log` in the private lab). The differential tests compare typed events, lock-group boundaries, polls and remaining commands against the ordinary interpreter. Live coverage and timing remain unmeasured.

* `uses_fused_templates_with_fresh_values_and_preserves_polls`
* `mismatch_in_the_middle_does_not_replay_prefix_or_consume_the_next_command`
* `randomized_training_collision_and_guard_differential`

Run `cargo test --locked -p larp-gpu --features replay --lib list::thin::` from the checkout. Check live stability, memory, queue ordering, dropped work and matched visuals before attributing performance changes to this path.
