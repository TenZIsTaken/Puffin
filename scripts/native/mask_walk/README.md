# Wave32 mask traversal and dependent record reads

This offscreen D3D12 experiment compares **one projected address dependency** from the observed 5cf00dc39042edaf compute program. It asks whether keeping two raw buffers fixed saves work, and whether an independent implementation can expose parallelism across active bits of a mask. It uses generated inputs only. The result cannot measure a complete shader, specific title inputs, gameplay coverage or overall translation overhead.

## Why this slice

The [observed census](../../../docs/windows-observed-layout.md) ranks the whole event fifth among matched events. Its two raw views account for 103 static loop reads across the complete program. The [mixed binding experiment](../../../docs/windows-mixed-bindings.md) produced an actual adaptive and mixed driver PSO without a replacement. The [independent archive reader](../../translation_mask_walk.py) checks the selected instructions in both programs. They span 21 of 75 static sites on the first raw view, 3 of 28 on the second and both mask texture loads. Alternative branches share a common set of fields. A completed synthetic visit consumes 22 raw DWORDs.

The [GPU code](walk.hlsl) implements three distinct compute programs with one 32-lane wave per XY group. The same mask texels, bounded raw views, remap entries and per-lane work reach all programs. The CPU supplies no decoded masks, addresses, packed keys, counts or result tokens.

| Arm | Binding | Work |
|---|---|---|
| A | Heap indices at b0 words 2, 3, 10 | Wave-uniform visits, two singles indexed like the adaptive program |
| B | Fixed raw t0 and t1 in space 2, heap texture at word 8 | Same visits with a fixed prefix |
| C | Fixed raw t0, t1 and texture t8 in space 2 | One lane per potential bit, combine covered pairs and redistribute tokens to all 32 consumers |

A and B retain 24 root DWORDs for b0. C needs four, including the byte extent from the original record SRV description. All share b128 in space 1 for the remap and an output root UAV. These are the projected layouts. The original full roots have 40 and 42 DWORDs across all bindings. The HLSL front end produces integer raw reads where the archived shader transports bits through float loads. Only the bit patterns are consumed here. A and B use an entry-block handle for each logical view. Optimizers may schedule annotations and arithmetic differently.

## Inputs and invariants

* A 16 × 16 × 9 unsigned four-component texture represents table 1 entry 6. The x channel at z=0 encodes the inclusive mask-word interval as low and high halves. Reject the all-ones header and skip descending intervals. Each nonzero word at z=word+1 emits ascending bit IDs. Keep the 4,096 iteration guards. The bounded inputs reach at most eight words and 32 visits per word.
* Table 0 entry 27 has a 512-byte stride. Its +84 low nine bits and +16 bits 9 through 17 each have a 511 sentinel. On a key match, b128 rows 9 then 10 compare x and supply y. One explicit uniform input chooses the remapped predecessor 173 or the original-key predecessor 222 at the merge. The unmatched path uses the original key. The test conditions on passing the intervening material predicates. It excludes the earlier three-component +16 read, the separate +128 pair, votes, lighting, atomics and genuine output textures.
* Table 0 entry 0 has a 136-byte stride. Read offsets +0, +96, the directory pair +20, +112, then the fields common to blocks 231 and 260. Retain the signed index and low two bits at +0 as an observable branch tag. Both paths fetch the six pairs +48, +56, +16, +24, +32, +40 and scalars +92, +100, +4. Byte shifts come from b0 word 1 at bits 30 and 28. The directory +16 and +20 apply unsigned min after adding bias. Other addresses clamp before adding bias. All indices here are below 512 and the large hardware address clamp never saturates.
* C assigns each set bit to its corresponding lane. For a full range it fetches the 12 adjacent words in three Load4 operations. Null and short ranges retain pair loads. All lanes reconverge before WaveReadLaneAt. Each consumer then folds the same tokens in the original order using its own seed. This workload is valid for the specified uniform inputs and independent visits. Transplanting this algorithm to the full shader requires a separate proof for material predicates, participation, wave operations and effects.

The [CPU oracle](oracle.hpp) enumerates all 256 candidate IDs independently by group. The 24 trace cases use eight groups. Each visited ID emits 28 words including control values, exact loads and its token. Unvisited entries and both surrounding guards retain poison. Cases 0–15 move the physical data independently through all four byte biases on each buffer. Cases 16–23 exercise remap bypass, duplicate keys, shortened record and directory views, each shaped null and a changed physical record base. Cases 24–31 use the actual timed programs on 256 groups. Each thread publishes two rolling checksums, count and header. Verify every output word. An equal checksum alone cannot establish all intermediate values on untraced inputs.

## Build and independent CPU checks

Use a fresh private SDK directory, MSVC x64 and Windows SDK 10.0.26100.0 with DXC and Python 3. The checked host uses the high-performance 10de:2c05 Wave32 adapter and the approved signed Agility SDK 620 runtime in `D3D12\D3D12Core.dll` beside the executable. The runner checks that file's hash and the loaded module's location. Supply the matching runtime before any device call. The CPU command requires no device.

~~~powershell
$src = (Resolve-Path scripts\native\mask_walk).Path
$out = Join-Path $lab tests\mask-native-repro
New-Item -ItemType Directory -Path $out -ErrorAction Stop | Out-Null
python -IB scripts/translation_mask_walk.py "$lab\tests\observed-01" --out "$out\archive.json"
if ($LASTEXITCODE) { throw 'Archive failed' }
Push-Location $out
try {
    foreach ($a in 0,1,2) {
        foreach ($t in 0,1) {
            $s = "cs$a$t"
            dxc.exe -T cs_6_6 -E main -O3 -Ges -WX -D"ARM=$a" -D"TRACE=$t" -Fh "$s.hpp" -Vn $s -Fo "$s.dxil" -Fc "$s.txt" "$src\walk.hlsl"
            if ($LASTEXITCODE) { throw $s }
        }
    }
    cl.exe /nologo /W4 /WX /std:c++20 /EHsc /O2 /utf-8 /I. /Foreplay.obj /Fereplay.exe "$src\replay.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'Build failed' }
    .\replay.exe --cpu > cpu.log
    if ($LASTEXITCODE) { throw 'CPU oracle failed' }
    python -IB "$src\test_oracle.py"
    if ($LASTEXITCODE) { throw 'Oracle tests failed' }
    python -IB "$src\test_oracle.py" cpu.log .
    if ($LASTEXITCODE) { throw 'CPU receipt failed' }
} finally { Pop-Location }
~~~

Retain raw stdout in ASCII or UTF-8 and separate stderr, child exit status, compiler identities, sources, SDK files and all artifacts. The [Python reader](test_oracle.py) reconstructs the six inputs and all 32 expected row digests, checks embedded shader hashes against the DXIL binaries, and checks each paired listing's entry producers, slot indices, fixed table roles, shapes and static load counts. Treat listings as separate compiler artifacts. Their contents alone cannot authenticate a binary. Do not use the first mask-native-01 A build. Its uniform raw heap producers were inside the visit loop. The guard rejects it. For mask-native-02 all five focused CPU tests and the independent receipt checks passed. The private CPU receipt SHA-256 was `3dbdb5a98e35729dbdf4f45cc1ccadac198e247a6893cb42d5534158ca7f1a56`. It must be rechecked for the actual output encoding and toolchain.

## Device modes

Each invocation repeats full CPU preflight. Every device mode next runs all 32 checks on all three arms, requiring exact readback and the expected CS invocation counts. Stop on any mismatch, unexpected adapter, module, feature, timing, readback or fence error.

* `--verify` stops after correctness. Use a separate process for each authorized hardware decision.
* `--measure` executes 12 blocks. Alternate sparse and dense precedence. Pair every permutation of ABC with AAA using the same three physical labels twice per domain, reversing control precedence. Each interval includes root and PSO selection, four dispatches with distinct results, and a transition to copy source. Copy each interval's results outside the timestamps. One list submission and wait per three intervals. Check every job's output again. GPU timing uses the direct queue's timestamp frequency. QPC triples bracket recording, issue after close, and observation of the completed fence. They include recording of queries, barriers and transfers. Separate CPU and GPU timings. The [independent reader](../../translation_mask_timing.py) checks the schedule, receipts, order, exposure and position controls. Keep all observations, including losses and unstable controls.
* `--phase A`, `--phase B` or `--phase C` runs **one** dense arm for counter sampling. Four preclosed direct lists own separate outputs, timestamps and readback slots. Retire the slot's fence before submitting that list again. Each list issues 32 direct dispatches to disjoint spans and an output UAV barrier. Resolve the two timestamps outside that interval. Stop feeding new work after 2,200 ms of completed GPU intervals, then drain the ring. Bound submission count to 131,072 and feed time to 20 seconds. A failed phase supplies no result. Every slot's final output is read back and compared after draining. Intermediate repetitions overwrite their preceding results, so only the final images and preflight are compared.

Phase logs contain raw queue timestamps, QPC before submission and after observing each fence, and queue calibration pairs bracketing the entire phase. The final GPU busy field is the **sum of measured intervals**, including barriers. The first-to-last GPU span can also include gaps. The host bracket starts immediately before the first submission and ends after the last fence is observed. Keep bracket uncertainty, CPU waits and any gaps visible. Exclude preflight, setup, final readback and log emission from a steady counter window. Phase lengths and dispatch counts adapt to the arm. Use them for isolated counter diagnostics, separate from the counterbalanced timing experiment.

## Results on 16 December

The independently reconstructed CPU receipt and all six generated shaders matched. Three fresh --measure processes on the RTX 5070 Ti, driver 621.24, completed all 32 preflight cases in each arm, 4,989,696 preflight words and 18,878,976 timed words per process, zero cross-clock warnings. Timing uses 1 GHz direct queue queries. Each interval includes four dispatches and the output transition. Values below are per-dispatch medians in microseconds, including that amortized transition. The C/A column divides total interval ticks within one process. The last column is the largest divided by smallest of the three all-A position medians.

| Domain | Process | A indexed | B fixed raw | C cooperative | C/A | A/A positions |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Sparse | 1 | 1.696 | 1.524 | 1.432 | 0.8350 | 1.328 |
| Sparse | 2 | 1.652 | 1.536 | 1.384 | 0.8271 | 1.228 |
| Sparse | 3 | 1.816 | 1.740 | 1.384 | 0.8224 | 1.272 |
| Dense | 1 | 13.180 | 11.928 | 2.820 | 0.2151 | 1.061 |
| Dense | 2 | 13.156 | 12.004 | 2.888 | 0.2153 | 1.070 |
| Dense | 3 | 13.220 | 11.976 | 2.712 | 0.2028 | 1.068 |

Dense C took less time than either A or B in all 36 treatment blocks. The six order-specific median C/A ratios span 0.198–0.233. Retain the all-A excursions, including 1.71 and 3.78 for C/A labels on dense block 4 in the first two processes. The matched-treatment ratio divided by its all-A ratio has per-process medians 0.214, 0.220 and 0.200. B beat dense A in 35 of 36 blocks. Its 9–11% aggregate reduction is smaller than the pooled all-A absolute B/A p95 of 11.8%. On sparse inputs C beat A in 31 of 36 and B in 23 of 36. Position effects are large compared with those differences. Keep these smaller results exploratory.

The first counter series under mask-native-02 reached the original 32,768-list limit in C after two successful phases. Keep the independent timing logs. Exclude that interrupted counter series. Raise only the number of preallocated receipt rows and the matching parser limit to 131,072 lists. Rebuild to mask-native-03. Require identical CPU receipt, DXIL binaries, list width, duration, guard and readback conditions. The following independent ABCCBA series passed.

| Arm | Dispatches | Whole samples | Timed GPU fraction | Graphics active | SM occupancy | DRAM use | Power getter W | Energy delta / time W |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A | 310,688 | 17 | 96.5% | 98.6% | 28.8% | 1.16% | 166.3 | 191.0 |
| B | 337,344 | 17 | 96.7% | 98.4% | 28.9% | 1.07% | 161.5 | 180.2 |
| C | 1,635,936 | 19 | 85.9% | 97.8% | 27.4% | 1.62% | 150.6 | 162.2 |
| C | 1,635,648 | 19 | 85.8% | 96.7% | 27.0% | 1.62% | 151.5 | 169.5 |
| B | 336,576 | 17 | 96.5% | 99.3% | 29.1% | 1.23% | 162.1 | 190.3 |
| A | 309,920 | 17 | 96.5% | 98.1% | 28.7% | 1.19% | 172.7 | 194.4 |

[Counter collection and replay](../../translation_phase_counters.py) use the conservative intersection of both QPC calibrations. Whole intervals cover 93.5–94.3% of each trimmed window. The first A clocks ranged from 1,710 to 2,880 MHz. All later phases stayed between 2,880 and 2,910 MHz. Keep the ramp. The timed fraction divides the sum of measured list spans by the first-to-last GPU span. Faster C spends a larger fraction between measured spans. Power and energy samples are device-wide and have different acquisition behavior. Both series show lower values during C. The magnitude disagrees, so neither is a precise shader-energy measurement. Do not substitute a wattage ratio for performance.

The result supports parallel processing of suitably dense, independent work. C also changes descriptor layout and widens bounded reads. It does not isolate a single instruction optimization. A single integer token suffices for this synthetic consumer. The original consumer requires more data, intervening wave choices and side effects. There is no full-shader, gameplay or native-port result from this experiment.
