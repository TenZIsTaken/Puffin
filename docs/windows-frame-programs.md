# Reusing translation work across frames

## Experiment

C02 saw about 150,000 root arguments considered and 89,000 host setters per observed frame. The busiest third of reporting windows had 2.373 ms/frame of GPU gaps overlapping deferred work. The [queue study](windows-queue-supply.md) shows that the CPU wait itself was much longer. The experiment asks whether reusing structural information across stages of recording and submission reduces exposed work. Measure deferred translation, actual GPU completion, aggregate cycles, frame tails and memory together.

Use a Windows build with `replay` and without `diagnostics`. All four changes are disabled by default. With `LARP_FRAME_PROGRAM=1` the runtime requests all four. Each individual switch set to `1` also works on its own. A local `0` removes that part from a diagnostic. No new switch here changes shader identity. Keep [dense shader packing](windows-dense-user-data.md) fixed when measuring these runtime changes.

| Bit | Individual switch | Reused information | Required live work |
|---:|---|---|---|
| 1 | `LARP_BIND_PROGRAM` | [Stage program](../crates/larp-gpu/src/draw/bind_program.rs) for a final PSO layout | Table staging, promotions, all current user and resource inputs, list holds, writes and invalidation |
| 2 | `LARP_THIN_PLANS` | [Deferred command shapes](windows-command-plans.md) and homogeneous spans | Header and operand guards, active recording payload and setter effects |
| 4 | `LARP_REPLAY_TABLE_PROGRAM` | [Dense transient layouts](cpu-replay.md#dense-transient-descriptor-programs) | Layout proof, record reads, current descriptor resolution, outstanding work and live epochs |
| 8 | `LARP_DEPENDENCY_PLAN` | [Submission patterns](windows-dependency-plan.md) for watch, refresh and write declarations | Live owners, ranges, boundaries, recording stamp, card plans, pending work and copy-back |

[Selection](../crates/larp-gpu/src/programs.rs) logs a mask once per process when requested. Disabled deferred lists, descriptor capture, exact reuse, non-production decoders and fine-grained Tracy recording can remove lanes. The [timing](../scripts/translation_pairs.py) and [visual](../scripts/translation_shots.py) tools accept either the unified switch or a single isolated lane. They reject a mixed treatment, missing or duplicate startup evidence and a partial candidate mask. The control uses an absent switch. The unified treatment requires mask 15. Selection establishes configuration only.

## Pipeline and ownership

Each stage of an actual PSO owns a lazy program. A translated shader can appear in many PSOs with different final root indices. Never share the executable between those occurrences. Lower only at first bind, once final selection of replacement, fallback, quad variant, promotion and root sharing is complete. The program contains no resource identities, pointers into a command stream, heap handles, staging addresses or retained title data.

Constant patches join adjacent source and destination words of the same root into one bounded copy. Short or missing input leaves zeroes. A staged-table ordinal is a hint and requires the correct slot, with the original lookup available. Computed words, live SRV bias, quad mask, shifts and memory base remain current. The program resolves all view kinds through the same current-list mechanisms and sends arguments through the normal state tracker. The original root replay probe sees these setters. RT-specific layouts, unknown words, duplicates or invalid widths use the ordinary binder. Once execution has started, a failed live lookup takes the ordinary failure path without re-executing earlier effects.

## Cost and decision

Use existing `LARP_CARD_TIMES=lists` counters for stage and table coverage in a diagnostic session. The stage line gives selections, earlier-frame selections, ordinary fallbacks, source words, patch operations, view operations and host setters per frame. Binding operations include the cache preparation instruction. Setter totals cover **all** stages including generic work and promotions. Thread-local counts can straddle report boundaries. The selected count occurs before execution, so check losses independently. Compilations are cumulative. Live and peak bytes include the program and its two boxed arrays, excluding the once cell in every stage, allocator rounding and fragmentation. Use process and device accounting for actual memory.

`LARP_SUBMIT_TIMINGS=1` enables the other two reports. Choose compatible instruments before a diagnostic. Keep observers out of score runs. No timing claim follows from how many templates are selected. If the candidate covers little expensive work or increases memory or stalls, inspect the missed structures before another live comparison. Use the [indirect packet model](windows-root-packets.md) to decide what draw sequences could eliminate setter calls themselves.

The 15 December 2026 shared debug library batch passed 34 selected CPU tests. The separate offscreen graphics replay passed after the checkpoint correction. Neither exercised these four components during actual gameplay. Their cross-component image, ordering, hardware and performance validation is pending.
