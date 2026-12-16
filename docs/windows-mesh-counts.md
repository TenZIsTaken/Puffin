# Early mesh output counts

[The experimental pass](../crates/larp-shader/src/emit/bitcode/opt/mesh_early_counts.rs) moves the single `SetMeshOutputCounts` call ahead of independent vertex and primitive processing where both output counts are already known. The hypothesis is that earlier output allocation can overlap more shader work. It could also reserve output storage for longer, reduce concurrency, or make no difference after driver scheduling. **No GPU performance gain has been measured.** Keep this switch off by default.

Use `LARP_MESH_EARLY_COUNTS=1` to opt in, or `report` to opt in and print placement and pressure diagnostics. The shader cache key includes both the source and setting. The late compiler hook runs after [mesh arithmetic scheduling](windows-shader-work.md) when DEAD and REUSE run. [Single final index export](windows-mesh-indices.md) has a separate switch. The comparisons below isolate early placement from both.

## Why two forms

[Archived stats01 DXIL](windows-shader-work.md) for 4d13 reads both raw counts from the first participating lane before the vertex branch. Its final guards use the raw values, an invalid flag and the checked counts. Moving all thirteen checking operations together with the call would extend three extra lifetimes across the vertex body and five loops. Keep both wave operations and all later output guards at their original sites.

For the exact recognized 128-limit guard, let `v` and `p` be the two raw 32-bit counts. Decrementing either by one with unsigned wrap puts 1 through 128 into 0 through 127. A zero wraps to all ones. The two decremented words have no bit set above bit 6 exactly when both counts are valid. Therefore the shared rejection test is `((v - 1) | (p - 1)) >= 128`. Rejecting either input selects one for **both** outputs. The recognized extra clamps cannot change these values. Emit six instructions near allocation and six at the original guard site, replacing thirteen. Keep the original identifiers for the three late results. Decline when any intermediate value escapes.

For b7a8 both counts are one plus provably bounded fields. The input mask or unsigned bit extraction must force a value at most 127. Move only the required increment and count call. All later checks stay in place. Adc5 has a loop-exhaustion return that can bypass allocation altogether. Moving its call ahead of that return could promise outputs on a path that writes none. This case stays unchanged.

## Control flow and fallback

* Require one reachable count call and at least 64 intervening body instructions. The new block must dominate the old block. The old block must dominate every return. Cross only arithmetic or reads. Keep wave, memory-write, barrier and output operations in place.
* Reject irreducible cycles, cycles covering either call site and unproved back edges. Each recognized loop has one entry, a zero-initialized 32-bit counter incremented by one on each repetition, and an exit forced at a constant unsigned limit no greater than 1,048,576. At most fourteen reverse-order edges are admitted for the existing liveness solver.
* Compare the compiler's peak live scalar estimate and live-out counts at every loop tail. Restore the original instruction bodies and definitions if any increases. Physical register allocation, convergence and hardware output behavior require separate evidence.

## Focused checks on 16 December 2026

The four CPU checks exercise both emitted forms, bypass returns, unsupported loops, intervening writes, changed count expressions, escaped helpers, wider masks and rollback when early pressure increases. For the compact form the test evaluates both emitted sites on all 68,121 pairs drawn from 0 through 256 and four high-bit and wrap cases. All four checks and source completeness passed.

The [pair fixture](../crates/larp-shader/src/emit/bitcode/indexed_links_tests.rs) compares five frozen source pairs twice, with the ordinary and quad-mask pixel programs. Both arms use the ordinary root layout. Both disable scheduling and final index merging. Only the candidate enables early placement. All comparisons passed SDK validation and identical geometry metadata, pixel modules and link choices. The controls for 7c64 use the original source translation. Its active gameplay replacement was outside this check.

| Geometry + pixel prefixes | Early placement | Static body instructions crossed | Estimated live peak | Geometry DXIL bytes |
| --- | --- | ---: | ---: | ---: |
| 4d13 + 0fb6 | Compact checks, five capped loops | 4,025 | 141 → 141 | 46,951 → 46,943 |
| b7a8 + 43e2 | Bounded fields, two lowerings | 652 and 691 | 71 → 71 | 12,856 → 12,856, contents changed |
| 7aff + 7c64 | Vertex control | — | — | 3,697, identical |
| adc5 + 64ea | Declined | — | — | 81,520, identical |
| 25eb + 1cd9 | Vertex control | — | — | 4,714, identical |

The crossed count excludes phis, branch terminators and the placement blocks, and includes both arms of intervening branches. Neither this measure nor the byte count represents executed instructions, time saved or workload coverage. The two b7a8 lowerings belong to one source. All 47 prior pair, stage, export, scheduling and combined diagnostic lines matched `mesh-abi-02.log` exactly when rerun alongside the isolated candidate. The original checks used `tests/mesh-early-01.log`. The additional rollback test and comparison with the earlier controls used `tests/mesh-early-02.log`.

## Reproduction

Use the private Windows SDK shell, host test target and frozen files from the [index export checks](windows-mesh-indices.md). Run in a fresh process with unrelated overrides absent.

```powershell
$lab = "$HOME\PuffinLab"
$env:CARGO_TARGET_DIR = "$lab\tests"
$env:LARP_DXIL = Join-Path (Split-Path (Get-Command dxc.exe).Source) 'dxil.dll'
$env:LARP_TEST_SHADER_RECORDS = "$lab\seed\cache\pipelines\created-shaders.bin"
$env:LARP_TEST_GRAPHICS_PAIRS = '4d13d75c51c8ffca+0fb6c60a7fb33330,b7a81f5b96f4ca93+43e24028d4a1faef,7affbd5bbaa830f3+7c649c422f6208e4,adc5c689b0552cc2+64ea0f3428db6a24,25ebc92075b62822+1cd9bc634417a981'
$env:LARP_TEST_GRAPHICS_MODE = 'adaptive'
$env:LARP_MESH_EARLY_COUNTS = 'report'
$env:LARP_TEST_MESH_PASSES = '1'
$env:LARP_MESH_SCHEDULE = 'report'
cargo test --locked -p larp-shader --lib --features host -- early_counts sources_includes_emit_abi --nocapture --test-threads=1
cargo test --locked -p larp-shader --lib --features host -- profiled_graphics_pairs --ignored --nocapture --test-threads=1
```

At the [next substantial experiment](windows-native-goal.md), validate actual geometry and all output channels against the original and an independent native workload before scoring. Include the two eligible forms, invalid and divergent cases, and the combined compiler settings planned for gameplay. Compare allocation stalls, resident groups, physical registers, spills and GPU time on identical inputs. The existing independent final-index fixture does not exercise this transformation.
