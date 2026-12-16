# Puffin native efficiency goal

**Active.** The user’s 2026-12-15 testing amendment governs how to pursue the original objective. Preserve this amendment when resuming the project. Keep the supplied project specification, subsequent user guidance and [engineering journal](windows-native-journal.md) together as the working context.

## Engineering priority

Spend the bulk of engineering time on substantial changes that remove recurring translation work, memory duplication and synchronization. Start from the largest costs supported by existing traces. Challenge the current design. Use parallel investigations where work is independent. Favor architectures that can generalize across compatible workloads and hardware.

The current direction is to compile recurring graphics work into reusable plans, resolve changing inputs at execution, and preserve ordering, resource lifetimes, synchronization, and the original fallback path. Treat the choice of architecture as an experiment. Change direction if the evidence calls for it.

## Testing cadence

* During implementation, use source inspection, archived traces, focused unit tests, differential checks, and offline replays. Reuse known-good baselines. Avoid repeated full builds, game launches, long timing blocks and screenshot trips for small edits.
* Group related changes into a coherent experiment. Before a costly test session, record the hypothesis, what evidence is missing, what the run will distinguish and which decision it can change. Collect compatible diagnostics together. Separate intrusive profiling, screenshots and cold starts from scored gameplay.
* Run representative gameplay when a significant implementation is ready to assess or a specific unresolved risk requires live evidence. If a run is compromised, record and exclude it. Address its cause before scheduling a replacement. Avoid automatically cycling the same route to chase noise.
* Use isolated switches, ablations and counterbalanced controls to attribute meaningful gains. Keep failed experiments and outliers in the history. Reject any change that loses work or changes the intended image or game behavior.
* Maintain the journal, benchmark history, ranked bottleneck inventory and next action. Continue engineering across milestones. At a genuine interruption, preserve the branch, source revision, ongoing jobs, private artifact locations and concrete next step.

## Unchanged acceptance criteria

Independently verify **all five** on identical hardware and equivalent work.

1. Real throughput is at least 95% of an independently optimized native reference.
2. Real-frame p95 and p99 are each at most 110% of native.
3. Translation adds less than 5% to CPU execution and less than 5% to GPU execution, each relative to the corresponding native cost.
4. Translation adds at most 10% system memory and at most 10% VRAM relative to the equivalent native resource requirements.
5. Preserve graphical correctness, resolution, graphical features, game behavior, stability and existing compatibility.

Build defensible independent native workloads where a direct comparison is unavailable. Treat existing Puffin versions as regression controls. Before declaring completion, require repeated controlled benchmarks, representative gameplay, independent replay, hardware performance counters and visual regression checks. Keep component results scoped to the measured work. Whole-game parity requires whole-workload evidence.

## Operator constraints

Use the 4K display for all visible testing. Leave the 1440p display off. The established comparison renders at 2560×1440 on the 4K display. Preserve settings and avoid quality reductions, frame generation, driver changes, hardware tuning and skipped work. The operator has undervolted both processors. Reported full loads are around 220 W on the GPU, up to 250 W under unusually heavy load, and around 100 W on the CPU. Preserve those profiles. Power is a diagnostic signal, never a target by itself.

Protect the game installation, user saves, caches and known-good builds. Use isolated copies. Keep game-derived data, traces and captures private. Experiments remain opt-in until validated.

The operator reported on 16 December that they were away from the office and following the project from their phone. Handle unattended tests autonomously while this applies. Keep focus, display and input validation automatic. There is no need to ask the operator to leave the mouse alone. Retain the evidence standards and batch testing cadence.
