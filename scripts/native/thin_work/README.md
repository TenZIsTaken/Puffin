# Thin-list partition audit

This Windows replay diagnostic observes a short cohort of deferred recordings.
Use it to test what a scheduler would cut on the **same ordered command
shapes**. A separate, matched uninstrumented experiment is necessary to measure
a performance change. No capture belongs in a scored process.

## Independent rendering experiments

These are opt-in on native Windows replay builds without diagnostics. Neither
switch affects the shader cache key. Start with both absent. Use the same
rendering settings, seed and fixed route for each arm.

| Runtime switch | Change on the translation worker |
| --- | --- |
| `LARP_THIN_WORK=weighted` | Hand off costly chunks sooner and include queued draw or dispatch commands in the remaining work estimate. Requires deferred lists, largest-first scheduling and no automatic switching. |
| `LARP_THIN_DIRECT=1` | Complete an immediately following direct draw or dispatch under the preceding setters' state lock. Works with ordinary setter runs or compiled setter plans. |

The second experiment issues at most one final command. It retains the
current list, every live argument and the original draw / dispatch methods.
It never crosses an abandonment poll, another list, a pipeline change or a
submission boundary. Unsupported mesh dimensions, extended mesh flags or
payloads, indirect calls and chunks with packet or mesh observers keep the
ordinary call wrappers. Direct issue happens after command partitioning.
Changes to partitioning can separate an otherwise eligible pair.

For a material follow-up test, first check the same workload with the two
options independently and then together. Measure process CPU per present,
deferred wait and sleep distributions, memory retained by the chunk pool,
frame times and final images. Keep shader and pipeline misses, skipped work,
queue ordering, CPU load and display state in the receipts. Earlier cuts may
increase lock contention, wakes and live memory. These policy weights are a
hypothesis. No runtime outcome can be inferred from the shape counts.

## Standalone checks

From the repository root with the existing BLAKE3 Python package and Rust
toolchain available, run

```powershell
python -IB scripts/native/thin_work/test_verify.py -v
cargo test --locked -p larp-gpu --features replay --lib list::thin::work_trace::tests
```

The Python fixture generates synthetic submissions. It checks both directions of
the comparison, repeated submission, abandonment, a previously empty external
flush, missing and contradictory events and resealed mutations. The five Rust
tests exercise header-only traversal, malformed and oversized event sets,
publication ordering, the classification table and request parsing. Both
languages independently reproduce the same sealed bytes for a setter and
draw sequence with each policy, including the integrity trailer. Neither
suite needs a title, graphics device, clock measurements or recorded arguments.

## Optional future capture

In an isolated, unscored Windows replay child only, set
`LARP_THIN_TRACE=pan+1400,C:\private\jobs.twt`. Choose the offset
in advance. The example is an offset in **queue presents** from the first
metered scripted pan, not a preset scene label or a portable time in seconds.
Keep the existing scripted route and `LARP_PRESENT_INTERVALS=1`.
Use a new absolute filename ending in `.twt` under an existing private
directory. Leave `LARP_THIN_WORK` absent for word cuts. Request
`LARP_THIN_WORK=weighted` for a separate observation of the alternative.
The trace records the actual selection. Unsupported configurations that
fall back cannot authenticate a weighted observation. Keep the timing,
screenshot and other heavy probes separate.

For an accepted diagnostic with independently retained SHA-256 pins,
invoke the reader with the actual files and intended mode.

```powershell
python -IB scripts/native/thin_work/verify.py $trace --sha $traceHash --log $log --log-sha $logHash --after 1400 --mode words
```

The reader requires the matching pan anchor and success line and checks the
file trailer, policy, event bounds, worker and recording ordering, chunk
contents and all published cuts. It rejects explicitly invalidated runs.
These checks cannot replace route, build, setting, clean-exit and visual
admission. Keep output and traces private.

## Observation contract

* At the four meter callbacks starting with the requested queue ID, each
  new Recording observes one of four phase values. The next callback stops
  admissions. Eight queue presents later the writer seals the cohort. The
  cohort omits pre-existing recordings, and the phase is a sample of a gate
  at creation. It is not a list's frame of execution or a full-frame census.
* Only shape information crosses the capture boundary. A command tag has
  a four-bit class and 28-bit total word count including the header. The
  scanner jumps over every payload. The seven weighted classes are individual
  draw, dispatch and indirect opcodes, independent of arguments, effective
  count, visibility, pipeline or resources. Raw opcodes for unrelated state
  operations are grouped into broad categories.
* Publication and translation use monotonic one-based ordinals local to a
  recording. Execution records carry elapsed nanoseconds around translation,
  worker slot or inline, required at entry, abandonment before and after, and
  terminal state. Elapsed time includes waits and preemption. Publication
  precedes eligibility for queued execution and may occur while a previous
  chunk is running. Publication-to-entry includes backlog, owner contention
  and any back-list setup. Neither metric is exclusive CPU time.
* A submission marker comes after the front closes, before its outstanding
  work has necessarily completed. Multiple submissions do not repeat the
  recorded translation. Every external prefix boundary is recorded even
  when the original front had nothing left to flush. The other scheduler
  might have a nonempty tail at precisely that position.
* The trace seals at most 65,536 events and 2,097,152 command tags. The
  enabled arena uses about 11.5 MiB on x64 and remains allocated until exit.
  The detached writer can additionally allocate about 10.25 MiB. It alone
  waits up to two seconds for already reserved events. It creates the file
  exclusively. The reader refuses a torn file or any missing execution
  for published work. Missing hooks, exhausted capacity, failed output or
  failure to reach the boundaries do not supply evidence.
* With the option absent, recording creation checks one relaxed byte.
  Publication, translation and external/submit hooks test the recording's
  zero ID. The frame callback checks the cached request. There is no sample
  allocation, clock query, extra argument traversal or trace I/O in these
  inactive hooks. The active hooks do add work. In particular the header
  scan runs after timing but before the next chunk can be published complete.

## Offline comparison

For each submitted, unambiguous recording the reader concatenates all tags,
remembers exact external endpoints and reparses the stream under both
policies. A normal cut occurs after reaching 384 actual words. The weighted
policy can also cut immediately after a costly command once at least 192
actual words and 384 weighted words have accrued. Each costly command adds
32 to that chunk's estimate. CLOSE always hands over the terminal tail.
A forced external boundary still applies if neither ordinary rule has fired.

The actual scheduler must reproduce the observed chunk endpoints and reasons.
Both partitions must cover the original stream, never splitting a command,
and retain every required boundary and costly site. The report separates
recordings without a submission marker, observed abandonment, actual elapsed
observations and both shape distributions. A missing submission can mean a
later submission outside the window or an abandonment the hooks never saw.
The submitted multiset hash binds command shapes and repeated external
boundaries. It omits recording type, submission multiplicity, arguments,
resources and order between independent recording IDs. Keep every comparison
within one trace. Matching hashes cannot establish workload equivalence.

### Adjacent setters and direct operations

Each policy's `setter_terminal` report counts positions where a state setter
(class 10 or 11) immediately precedes a direct-form opcode (3 through 8) in
the same chunk. The verifier checks exact argument widths of 4, 5, 3, 4, 3
and 4 words respectively, plus one header per command. ExecuteIndirect is
excluded. External calls, chunk ends and recording ends break adjacency.
Every 64th command, starting from one at each chunk's first command, polls
for abandonment. A direct operation on that boundary is excluded. A setter
on that boundary can start a new run. `setter_terminal_same_trace` counts
the intersection and differences by command position in the same recording.

These are upper bounds on possible reuse of the preceding setter's state
lock. Dimensions, DispatchX thread-count flags and host readiness are unknown.
The mesh path handles x groups only. DispatchMeshX flags, payload and indirect
field are absent from the trace. An indirect argument can cause a return before
the state lock. The report separates non-mesh opportunities. It establishes
neither executed work nor any actual change in lock acquisitions or speed.

The capture has no queue membership snapshot, unrecorded commands, worker
availability model, driver behavior or counterfactual durations. It cannot
predict changes in list selection, work stealing, critical path, input latency,
throughput, tails, GPU execution or whole-title native parity.
