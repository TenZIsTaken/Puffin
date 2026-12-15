# Reusing deferred resource dependencies

Set `LARP_DEPENDENCY_PLAN=1` in a `replay` build for the experimental Windows submission path.
Default execution, builds with the `diagnostics` feature and fine Tracy
recording keep the original step executor. The switch has no effect on
shader or pipeline contents.

## What the plan saves

The existing submission code gathers watch ranges for pending buffer
refreshes. It then walks recorded steps to gather refreshes again and
declare each shader write. A third pass builds the per-copy range lists
for GPU comparison and eventual copy-back. The first two passes repeatedly
look up owners in hash maps. Even a duplicate shader write enters the
pending-range and flight locks before discovering the current submission
already holds that exact range.

The candidate compiles short sequences into index programs in
[`host/dependency_plan/program.rs`](../crates/larp-gpu/src/host/dependency_plan/program.rs).
A program identifies the first use of an owner, the two operations defining
its current refresh envelope and the first declaration of each exact write.
The submitter binds a program while collecting watch ranges and uses the
same binding during step execution and copy-back planning. Other lists
and later frames can reuse successful programs on the same submitter.

For example, a group reading A, B, A and A before declaring a write to A
still adds A before B. It obtains A's lowest start and highest end directly
from the current operations. An intervening write ends the read group.
If the same write recurs after another read of A, the new read is flushed
before the second declaration just as in the original path.

## Correctness boundaries

* Matching uses the current step kinds and equality of **live** Shadow
  owners. Every folded read must fit the current extrema and every removed
  write must equal an earlier declaration in owner, start and end. Hash
  matches alone confer no permission. No title pointer, old range, COM
  object, shadow reference, data, queue result or fence is cached.
* Current spans are checked against their owning shadow. Zero-length,
  overflowing or out-of-bounds operations end the candidate region.
  Exact refreshes, title copies, fills, host work and callbacks always
  go through the ordinary path. The program never crosses them. The card
  planner, flight checks, rechecks for stale sources, waits and post-flight
  handling stay live. A window containing a planned card operation is
  excluded. Each use checks for a new plan.
* Recordings only append these steps. Reset changes the host list ID
  before storage reuse. Bindings verify the ID, refresh epoch, storage
  identity and length with the deferred lock held. A mismatch runs the
  original steps. Any future in-place step mutation must invalidate the
  binding as well. No binding survives the submission.
* Watch collection and `Batch::add` already take the envelope of all plain
  reads for each copy. The compiled path preserves first insertion order.
  It calls the live watch check and the existing update path. It does
  not assume a buffer's contents are unchanged.
* Each write still checks for and flushes a pending refresh. For repeated
  writes the first full `Shadow::writing` call has already established
  the declaration and handled a prior closed-only range. `Flights::declare`
  counts a range once per submission. Until that submission lands, earlier
  flight retirement cannot free this declaration. The mapped-write counter
  still increments on every applicable visit. Copy-back keeps exact
  declaration boundaries and first-occurrence order. Card-copy declarations
  remain in their original position after each list.

## Budgets and verification

The 256-entry cache is allocated on first eligible use. Its table is
bounded to 40 KiB by a test. A submission can bind at most 4,096 lists and
1,024 windows of 8–32 steps. Only lists within the first 32,768 input
steps are inspected. The extra vectors live through declaration gathering.
Cache misses, guard costs, extra passes and temporary memory can make this
path slower, especially for short lists and distinct owners.

With `LARP_SUBMIT_TIMINGS=1`, inspect the `deferred dependency plans`
records alongside the ordinary submission timing windows.

| Field | Interpretation |
| --- | --- |
| `inputs`, `covered` | Total steps in participating submissions and those bound to useful programs |
| `hits`, `prior_frame` | Reused programs and the subset compiled before the current presented frame |
| `compiled`, `rejected`, `cold` | Compilations, stale template rejections and lookups of previously unproductive shapes |
| `refreshes`, `declarations` | Candidate reductions in envelope additions and exact declarations at bind time |
| `planned`, `stale` | Exclusions for planned work, then guard failures at any consumer |

The six standalone CPU tests on 2026-12-15 passed. They include 4,096
randomized windows, changed aliases and ranges, reordered extrema, full
32-bit masks, repeated writes with a new pending read, prior batch contents
and operation boundaries. The independent model checks the watch ranges,
flush sequence, first declarations, all write visits and surviving pending
refresh order.

The shared debug replay build passed the selected CPU tests. Compare identical
submissions with the switch off and on. Inspect watch, steps and card
preparation together. Require equal copy-back and refresh effects, live
dependency checks, stable images and unchanged draw counts. Include
changing resources, asynchronous retirement and ordinary fallback paths.
Reported reductions and model checks alone establish no speedup.
