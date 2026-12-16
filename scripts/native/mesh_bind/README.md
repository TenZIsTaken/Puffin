# Fixed raw bindings in a mesh access workload

The [packed access study](../../../docs/windows-packed-records.md) found four loops in the 4d13 mesh stage accessing three promoted raw resources. In the private packed-audit-final-01 report the same logical registers t0, t1 and t2, space 2 map to heap indices in b0 words 6, 7 and 8 in the adaptive arm. This experiment asks whether fixed signatures help *that access pattern*. It uses independently written [HLSL](records.hlsl), three synthetic device-local allocations, [a CPU oracle](oracle.hpp) and [a D3D12 runner](replay.cpp). No title data, binary, archive or driver cache is an input.

| Arm | b0 DWORDs | Binding for the three raw SRVs | Preparation |
| --- | ---: | --- | --- |
| A | 12 | Uniform ResourceDescriptorHeap indices 6th through 8th by zero-based word index | Three sparse heap slots |
| B | 8 | Separate fixed tables t0, t1 and t2 in space 2 | Same sparse slots as A |
| C | 8 | One contiguous table t0 through t2 in space 2 | Gather three original CPU descriptors and copy once |

B and C use identical signed mesh code. Every arm uses a root UAV in space 1 and the same direct heap flag. SetDescriptorHeaps precedes the root signature. Fixed ranges retain buffer bounds and use DATA_STATIC_WHILE_SET_AT_EXECUTE for the immutable inputs. Each descriptor references the same subrange in every arm. C uses a 12-slot ring within that same visible heap, populated from a CPU-only heap. No publication is overwritten before fence completion. All GPU work occurs on one direct queue. Initialization, poison fills, copies and readback retain all resources through completion.

## Matching the access pattern

* Each group has 128 threads, three degenerate vertices, one triangle and no pixel stage or render target. The output UAV keeps all selected fields observable. The first b0 row drives synthetic source row, address mask, traversal mode and lane stride. Word 4 is the NVIDIA runtime zero. Word 5 stores the three two-bit bias fields at bit positions 30, 28 and 26. Both programs add the runtime zero when loading other rows. The indices in A are uniform.
* Each source is a 912-byte row of t2. For traversal k from 0 through 3, displacements are 24, 4, 64 and 44 bytes. Each iteration reads the DWORD containing byte i, with the original clamped address and 0/4/8/12 byte bias. Select the unsigned byte and read its 60-byte record through t1 for the first two loops or t0 for the second two. Keep the equality exit and the 256-trip watchdog.
* The two longer paths read offsets 56 and 0 through 8, then two independent conditional groups at 12 through 24 and 44 through 48, each with a conditional read at 28. The two shorter paths read offset 56 then optionally 0 through 36 and 52. This reproduces the offset sets and vector masks in the [archived audit](../../translation_packed_audit.py). The four compiled programs in mesh-bind-01 all retain 30 raw load sites, 4 index and 26 record, with masks 1,1,7,15,3,1,15,3,1 and 1,1,15,15,3,1 repeated twice. The indexed programs retain three uniform heap handle sites.
* The data values, input row selection, exit lengths, active lanes, path predicates and accumulators are synthetic. The original floating-point calculations, two auxiliary root reads in the short paths, material sampling, rasterization and other geometry work are outside this experiment. Lanes and groups can differ substantially from the title. Scalar external address or descriptor-selection costs in Puffin are also outside it.

## Evidence requirements

The CPU builds expected results by direct byte indexing, array fields and arithmetic on unsigned words. It checks all 256 IDs at every byte position in every loop, all visited field positions, partial final words, inactive lanes, termination and invalid addresses. Cases 0 through 63 cover every independent bias triple. Cases 64 through 74 use an instrumented shader that writes the original bits from every visit, including both repeated groups. These cases test a record swap, each wrong shift independently, a moved index view, shortened views cutting through records, each null SRV and row 65,535 outside the allocation. The oracle requires changed outputs exactly in the affected loops. The last case must agree with a null index view. Every unwritten word must retain the sentinel.

Cases 75 through 82 verify the actual timed inputs. Each active lane writes one unsigned checksum per loop with a positional multiplier per fetched word and a rolling multiply-add per visit. These are exact comparisons of all declared outputs. A checksum cannot establish the identity of every intermediate. The separate trace cases compare every selected DWORD. Each preflight also checks the hardware MS invocation and primitive counts, including culled primitives, and zero AS, VS and PS invocations. On any mismatch timing is refused.

The timed schedule includes all six permutations twice in each of two domains. Each candidate block has a matching AAA block under the same position labels. Each order gets one candidate-first and one control-first pairing. The domains alternate precedence across blocks. Each labelled interval covers pipeline and root selection plus four direct DispatchMesh calls of 48 groups each. The eight domain uses eight visits in each loop. The divergent domain skips every eighth lane and varies visits from one to 32. Field groups still branch on record values in both domains. Each call has distinct sparse source slots and an independent output region. The outputs of all three intervals are checked after one block fence. Each measured interval includes the transition from UAV output to a copy source. Transfer its output to the corresponding readback slice before the next interval. No intervening clears, statistics queries or CPU waits. Require the largest all-A median by physical position to stay within 1.35 times the smallest for each domain, in addition to strictly positive, ordered intervals.

Report original GPU ticks, all paired ratios by position and the all-A positional null. Keep every outlier. The reported per-dispatch cost divides the four-call total by four. It includes root changes and GPU execution. Unchanged-state reuse, descriptor fetch locality, inter-dispatch overlap and position effects can influence it. CPU QPC ticks cover C's gather of three already-resolved descriptor addresses and CopyDescriptors. They exclude allocator and fence overhead, ownership checks, view creation, table resolution and other CPU work. Do not add CPU and GPU times together or infer production speed, shader parity or a whole-frame improvement from this fixture.

## Reproduction

Use a fresh x64 Visual Studio SDK shell with Windows SDK 10.0.26100.0, DXC and Python 3. The following CPU checks never create a device. The generated headers embed the compiled programs. A change in any compiled blob, input buffer or expected digest invalidates the checked CPU receipt. Retain earlier receipts when reviewing a new compiler.

~~~powershell
$src = (Resolve-Path scripts/native/mesh_bind).Path
$lab = Join-Path $HOME PuffinLab
$py = "$lab\venv\Scripts\python.exe"
$out = Join-Path $lab tests\mesh-bind-reproduction
New-Item -ItemType Directory -Path $out -ErrorAction Stop | Out-Null
Push-Location $out
try {
    foreach ($t in 0,1) {
        foreach ($i in 0,1) {
            $s = "ms$t$i"
            dxc.exe -T ms_6_6 -E main -Ges -WX -O3 -D"TRACE=$t" -D"INDEXED=$i" -Fh "$s.hpp" -Vn $s -Fo "$s.dxil" -Fc "$s.txt" "$src\records.hlsl"
            if ($LASTEXITCODE) { throw $s }
        }
    }
    cl.exe /nologo /W4 /WX /std:c++20 /EHsc /O2 /utf-8 /I. /Foreplay.obj /Fereplay.exe "$src\replay.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'Fixture build failed' }
    .\replay.exe --cpu | Set-Content -Encoding ascii cpu.log
    if ($LASTEXITCODE) { throw 'CPU oracle failed' }
    & $py -IB "$src\verify.py" cpu.log --cpu
    if ($LASTEXITCODE) { throw 'CPU receipt failed' }
    & $py -IB "$src\test_mesh_bind.py"
    if ($LASTEXITCODE) { throw 'Reader tests failed' }
    Get-FileHash replay.exe,cpu.log,ms*.dxil
} finally {
    Pop-Location
}
~~~

Run only the trusted executable in a coordinated hardware window on the RTX 5070 Ti with fixed 32-lane waves, mesh statistics, SM 6.6 and binding tier 3. The optional --gpu switch runs only the preflight. Use --time once for the integrated decision. It includes the entire preflight and is required by the device reader.

~~~powershell
Push-Location $out
try {
    if (Test-Path device-01.log) { throw 'Preserve previous run' }
    .\replay.exe --time | Set-Content -Encoding ascii device-01.log
    if ($LASTEXITCODE) { throw 'Device comparison failed' }
    & $py -IB "$src\verify.py" device-01.log
    if ($LASTEXITCODE) { throw 'Receipt failed' }
} finally {
    Pop-Location
}
~~~

The [reader](verify.py) validates the program and oracle manifest, preflight receipts, order, case counts, fences, timing sequence and completion. Exact output comparisons run in the executable. The log does not contain complete GPU buffers for an independent re-comparison. A complete device receipt covers 87,197,640 preflight DWORDs and 14,160,384 timed DWORDs. Never use a partial receipt or the CPU tests as a device result.

The private mesh-bind-01 CPU run on 16 December 2026 passed 83 cases and five reader test groups. The executable SHA-256 was ace642e40ae0aa2ae1e5408264bf96a817b97dc21cc5b73059266a0e35b21a34. The canonical CPU log SHA-256 was 27af36b1986fcbb90c91171401cfb29d33258db19a65d4591e2f04fda04bc069.

## Offscreen decision on 16 December 2026

The first attempt failed timing order after a complete preflight. The next used shared timestamps and matched all outputs, but consecutive all-original dispatch groups sometimes took 106.688, 0.096 and 0.128 µs. Exclude both. With explicit output dependencies, tests/mesh-bind-03/device-01.log SHA-256 622254f20e547ace8ef8b8272ce5b48aded960ac409253dd539a9c6179c66dd3 passed all checks. The corresponding reader receipt SHA-256 is 39f947ca31b663eb8639a9f38f47614f3af1464b477f02ab52fde51c056ac458. All 83 preflight cases, 576 timed dispatches and 101,358,024 checked DWORDs completed. Times include the transition and are per dispatch as defined above.

| Synthetic traversal | Adaptive µs | Singles µs | Bundle µs | Paired B vs A | Paired C vs A | All-A position medians µs |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| Eight visits | 13.572 | 8.312 | 8.192 | −38.20% | −39.70% | 13.504, 13.404, 13.460 |
| Divergent | 39.076 | 22.820 | 22.760 | −41.76% | −41.68% | 39.116, 39.368, 39.260 |

B beat A in 12 of 12 blocks for each domain and all six order medians. All-original B versus A maximum absolute deviations were 2.73% and 2.31%. Keep the adaptive outlier in the eight-visit schedule and the 124.23% all-original C versus A deviation in the divergent schedule. Paired C versus B medians were −1.17% and −0.17%, with mixed order signs. C publication took 0.1 µs median per table, a single CPU tick, with maxima of 1.2 and 12.1 µs. Prefer B for further evaluation. No additional descriptor publication is required. One process, selected regions with synthetic arithmetic and inputs, no full mesh or pixel execution, no game score.
