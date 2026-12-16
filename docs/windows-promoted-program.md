# Compiled promoted SRV projection

## Opportunity

The [frame program](windows-frame-programs.md) already compiles bindings after promoted views have been resolved. In the original route every promoted bundle first resolves its individual members, assembles a slot vector and then tests the bundle cache. That work recurs on cache hits. A second target is the ordinary and heap-indexed SRV prefix before the bundle. Both paths consume the same shape-checked results.

These are frame-weighted means from 21 complete C02 windows. The low and high groups are the seven windows with the fewest and most draws per frame. The [queue study](windows-queue-supply.md) explains the interval selection and timing limits.

| Rounded counts per frame | Low | All | High |
|---|---:|---:|---:|
| Frames in sample | 1,763 | 4,481 | 1,264 |
| Draws | 4,031 | 7,119 | 10,624 |
| Promoted table outcome counters | 98,409 | 129,818 | 165,274 |
| Quick texture path | 36,462 | 42,494 | 49,060 |
| Raw staged path | 21,900 | 31,768 | 42,862 |
| Raw fed memo hits | 8,989 | 15,925 | 24,207 |
| Bundle hits | 3,407 | 5,156 | 7,183 |
| New bundles | 1,012 | 1,383 | 1,797 |
| Views copied into new bundles | 20,483 | 28,398 | 37,245 |

These counters pool graphics and compute. The old table and bundle counters include some UAV paths. Quick and take categories include non-raw views. Raw staged includes first use. Bundle hits include contiguous runs and subrange searches. These aggregates cannot identify consecutive uses of the same physical stage, repeated inputs, pure reads or readiness. The 78.86% bundle hit fraction is **not** projected coverage. Descriptor outcome counts are a different unit from the [89,273 host root setters](graphics-root-replay.md). The study establishes neither a setter time nor a prediction of frame-time savings.

Reproduce the counts from the repository root in PowerShell with the existing private archive.

```powershell
@'
from pathlib import Path
import re, sys
sys.path.insert(0, str(Path.cwd() / 'scripts'))
import translation_supply as s

lines = (Path.home() / 'PuffinLab/runs/C02/launcher.log').read_text(encoding='utf8').splitlines()
_, windows = s.gpu.parse(lines)
play, = s.route.plays(lines)
keys = ('promoted table SRVs space2', 'promoted bundles, table UAVs', s.BUDGET)
series = [[l for l in lines if k in l] for k in keys]
assert all(len(g) == len(windows) for g in series)
rows = []
for i, (prev, w) in enumerate(zip(windows, windows[1:]), 1):
    if prev.end < play.marks[0][0] or w.end > play.marks[5][0]:
        continue
    table, bundle, budget = (g[i] for g in series)
    assert all(abs((s.route.timestamp(l) - w.end).total_seconds()) < .050
               for l in (table, bundle, budget))
    data = {k: float(v) for k, v in re.findall(r'(\w+)=(\d+\.\d+)', table)}
    assert len(data) == 10
    data['outcomes'] = sum(data.values())
    data.update((k, float(v)) for k, v in re.findall(r'(bundle_\w+)=(\d+\.\d+)', bundle))
    data['draws'] = s.stats.fields(budget)['draws'] / w.frames
    rows.append((w.frames, data))
rows.sort(key=lambda x: x[1]['draws'])
assert len(rows) == 21 and sum(n for n, _ in rows) == 4481
for group in (rows[:7], rows, rows[-7:]):
    total = sum(n for n, _ in group)
    print(total, {k: round(sum(n * d[k] for n, d in group) / total, 1) for k in group[0][1]})
'@ | python -IB -
```

## What changes

`LARP_PROMOTED_PROGRAM=1` is independent of `LARP_FRAME_PROGRAM`. It requires Windows, the replay feature and diagnostics off. Wine and every unspecified or other setting use the existing binder. This experiment changes CPU resolution only. It preserves direct calls, PSO and shader layouts, root setters including suppression, original ordering and GPU work.

The [program](../crates/larp-gpu/src/draw/promoted_program.rs) compiles the finalized physical stage once. Its static instructions identify input groups, descriptor positions, raw bias lanes, root destinations and bundle registers. Root parameter numbering depends on the entire PSO. Each compilation receives a unique serial that cannot wrap. The executable is reusable across command lists. It contains no dynamic binding or descriptor data.

The preflight admits 4–64 SRV entries across at most eight source tables. It checks the highest used entry against the current heap for each group. All unusual out-of-heap raw cases take the ordinary binder. Bundle holes are allowed, duplicate registers decline. No descriptor has been read and no extra command issued at this decision. Current heap, live serial, host list, list part, bind domain, staged region and program identity guard each dynamic line. Four direct-mapped lines belong to a draw state. Returning tables or clearing state frees them.

* Every source read still occurs at its original ordinal, including repeated sources. The exact 32-byte coherent record must match. A changed table handle alone can never validate an entry. The previous placement is useful only after checking all current inputs.
* Only successful branches of the existing resolver can grant a shortcut. An unchanged fed record identifies the exact same append-only, heap-scoped raw memo entry. Its original hold and slot remain live. An unchanged staged record must still pass a fresh `stage::quick`, exact index, numbered and named slot, and the current read-ready test. The original live staged slot guarantees its shape and bias. The fast guard mirrors the no-mutation cases of `Seen::ready`. Refresh and texture-write epochs still apply. The original object-opening check runs at its existing boundary. Set retirement can drop a carried mapping without incrementing the global move counter, so that counter alone cannot prove a hit.
* Every other read passes the same coherent words to the ordinary resolver at that point. Constants, shaped nulls, fallback views, non-steady reads, changed identities and expired epochs retain all effects. UAV, sampler, root SRV, root CBV and generic table-list processing remain on their original paths. A dynamic failure stops at the same descriptor and invalidates the dynamic line. There is no second execution of the prefix.
* An unchanged complete slot vector may reuse an exact bundle-cache entry or an already contiguous run. Each hit still accounts for the ordinary bundle hit. Subrange choices can change as the map grows. Their searches always repeat. A changed vector uses the ordinary publication path and all original allocations and copies. A failed publication cannot attach an old destination to a changed vector.

## Lifetime and ordering review

The host list can contain pending refreshes and GPU writes. The projected binder preserves every descriptor read position and consults the current readiness **after** preceding entries. It never infers readiness from an identical slot vector. An unsteady read still runs even if its slot and the final bundle destination stay fixed. A write through another channel can invalidate a later entry in the same stage. Any changed read or failure preserves the ordinary prefix of effects. Submission, refresh tracking and fences stay in their original owners.

The fed copy is the permanent `heapfeed::FED`. The shortcut follows a successful `fed_table_srv_cache` insert or hit and returns the identical already-held slot. The staged path uses the lifetime in [stage.rs](../crates/larp-gpu/src/descriptor/stage.rs). A returned slot cannot be repurposed while that list is live. Mapping validity still has to be rechecked. The generic table rollback only returns previously unpublished slots from its own attempt. Neither the projection nor any of its stored integers owns resources.

On a cut, the part and host list change. On a reset or completed submission, draw-state cleanup discards the dynamic lines. The graphics and compute root trackers still restart on a host signature or heap change and after a foreign pass. Projection always calls the original setter or updates the current constant words, even on a fully repeated vector. It assumes nothing about which arguments the device retained. Foreign commands do not receive ownership of the staged or dynamic slots.

## Evidence gate

All six [CPU tests](../crates/larp-gpu/src/draw/promoted_program/tests.rs) passed in the 16 December development batch. They use a separate scalar interpreter of the original stage vectors and a deterministic source model. They compare source reads, effect order, counters, every output word, bias masks, publication, emitted setters, and partial failures. Other cases cover malformed layouts, epochs, cache identity changes, volatile subrange choices and heap-indexed stages. Reproduce with `cargo test --locked -p larp-gpu --features replay --lib draw::promoted_program::tests`. They cannot certify live D3D12 ownership or replace visual and hardware checks.

The existing promoted-counter report adds a `promoted SRV projection per frame` line in the enabled build. Use the same by-pipeline diagnostic configuration as C02. `stages` counts accepted executions including failures, `fallback` counts declines for stages with promoted SRVs, `rows` counts reads, `fed` and `staged` count successful shortcuts. `bundles` counts attempted final placements and `reused` counts stable complete vectors. Atomics are sampled independently. The byte gauges include allocated program payloads, line arrays, row and slot capacities. They exclude allocator overhead, short-lived compilation scratch, static counters, the inline per-stage once cell and the inline per-state cache pointer.

Four lines can retain up to 256 prior rows and 264 slot words per active state before allocator rounding. The per-stage program adds a bounded allocation per eligible PSO stage. Coherent reads and staged mapping checks still run. Comparisons, cache churn and checks can exceed the avoided lookup and assembly costs. Keep the switch off unless controlled tests demonstrate a net improvement. Pair enabled and disabled builds at identical shader flags, cache coverage, scene and settings. Require unchanged draws, errors, root setters, view accounting and graphics results, then compare CPU binding work, uncovered queue intervals, frame tails, allocation peaks and hardware counters. Repeat with indexed SRVs to separate slot resolution from changes in the shader interface. This experiment makes no native-parity claim.
