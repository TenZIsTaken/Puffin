# Drawing a fixed scene with five native D3D12 interfaces

This standalone Windows comparator uses original procedural geometry and synthetic integer material data. It creates an offscreen 512 × 512 RGBA32_UINT target. It consumes no game files, captures, drivers' private formats or Puffin libraries. It opens no window. The [draw-record cost model](../../../docs/windows-draw-record-model.md) motivates testing 20 live words and four promoted raw views. This distribution and scene are deliberately constructed.

## Equal scene, different organization

Each pass supplies all arms the same 4,096 rows of 96 bytes and one immutable 256 KiB buffer. A row contains eight geometry DWORDs, twelve material DWORDs and four absolute byte offsets. The offsets select **actual, disjoint, aligned 16-byte values**, one from each 64 KiB bank in shuffled order. Each bank element is used exactly once across the scene. No arm receives precalculated colors. The native arm gets the same offsets and material allocations as every direct arm.

| Arm | Submission | Root DWORDs | Root setters per pass | Dynamic upload bytes written | Dynamic upload capacity |
| --- | --- | ---: | ---: | ---: | ---: |
| split | Two stage-visible b0 spans and four PS root SRVs per draw | 28 | 24,576 | 0 | 0 |
| combined | One all-visible b0 span and four PS root SRVs per draw | 28 | 20,480 | 0 | 0 |
| cbv | One all-visible root CBV and four PS root SRVs per draw | 10 | 20,480 | 327,680 | 1,048,576 |
| indexed | Root CBV including four pairs of heap index and local byte offset | 2 | 4,096 | 458,752 | 1,048,576 |
| native | Two VS root SRVs and a single hardware-instanced draw | 4 | 2 | 393,216 | 393,216 |

The first four implementations each emit 4,096 separate four-vertex triangle strips. The direct SRV forms bind the immutable buffer at the requested absolute GPU addresses. Each shader issues four raw Load4 reads. Combined and CBV use the same shader binaries. CBV and indexed write complete 80-byte or 112-byte stage images to fresh intervals with 256-byte pitch. Indexed derives each descriptor and byte offset during the timed CPU publication. Its four immutable raw heap descriptors each span one bank. The shader-visible heap is bound before setting the directly indexed root signature.

The independently optimized native implementation copies all logical rows contiguously in one operation. It uses SV_InstanceID to locate each instance's 96-byte row and reads the four 16-byte values from the immutable buffer via the row's original offsets. It moves the uniform material calculation into the vertex shader and sends a flat attribute to the pixel shader. In every arm the final fold depends on the actual pixel position. The native comparison therefore includes both instancing and moving uniform work between stages. Compare the first four arms against each other to isolate the submission choices more narrowly.

## Correctness requirements

The [CPU oracle](oracle.hpp) generates a new permutation and new row data for every pass, independent of arm order. The geometry words describe one 6 × 6 shaded rectangle inside each 8 × 8 tile. The VS synthesizes strip corners at integral screen coordinates with an exact binary clip transform. The oracle assigns each pixel directly by its tile and position within that tile, independently of strip ordering. A one-pixel border on every tile remains zero. The 147,456 shaded pixels must all differ from clear.

All 20 input words and all 16 material DWORDs contribute to the integer output. The fold permutes channels and uses wrapping uint32 arithmetic. The CPU preflight changes each input field or source offset of the first row and requires a changed result. It checks unique tile ownership and byte ranges, complete bank coverage, unpacked record equality, untouched stride padding and guard bytes, and the full ordering design. It never reads CPU data from mapped upload memory.

The [device comparator](replay.cpp) verifies a complete clear before every draw list and checks all 1,048,576 output channels afterward, including every unshaded border. Independent upload arenas prevent one arm inheriting another's valid records. Command counts, constant widths and published bytes must agree with the fixed workload. The additional untimed GPU correctness mode requires pipeline statistics for 16,384 IA vertices and 8,192 primitives, nonzero vertex invocations and at least the expected number of pixel invocations. Every submission waits for its fence before reuse. A mismatch, failed API call, timeout or device removal fails the run.

## Build privately

Use a native Windows x64 Visual Studio developer shell with the Windows SDK, DXC and Shader Model 6.6 support. Choose a new private output directory. Keep the source, signed DXIL, executable hashes and tool versions with any comparison. These commands build only this fixture and run a CPU preflight.

~~~powershell
$src = (Resolve-Path scripts/native/draw-record).Path
$work = Join-Path $HOME 'PuffinLab/tests/draw-record-repro'
New-Item -ItemType Directory -Path $work -ErrorAction Stop | Out-Null
Push-Location $work
try {
    $modes = 'split', 'shared', 'indexed', 'native'
    foreach ($mode in 0..3) {
        foreach ($stage in 'vs', 'ps') {
            $vertex = [int]($stage -eq 'vs')
            $name = $stage + '_' + $modes[$mode]
            dxc.exe -T ($stage + '_6_6') -E main -Ges -O3 -WX -D "MODE=$mode" -D "VERTEX=$vertex" -Fh "$name.hpp" -Vn $name -Fo "$name.dxil" "$src\records.hlsl"
            if ($LASTEXITCODE) { throw "DXC failed on $name" }
        }
    }
    cl.exe /nologo /W4 /WX /std:c++20 /O2 /EHsc /utf-8 /I. /Foreplay.obj /Fereplay.exe "$src\replay.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'C++ build failed' }
    Get-FileHash "$src\oracle.hpp", "$src\pipelines.hpp", "$src\records.hlsl", "$src\replay.cpp", .\*.dxil, .\replay.exe
    & .\replay.exe --cpu 517
    if ($LASTEXITCODE) { throw 'CPU preflight failed' }
} finally {
    Pop-Location
}
~~~

Use separate coordinated hardware sessions. The first hardware adapter by high-performance preference must support resource binding tier 3, SM 6.6, root signature 1.1 and RGBA32_UINT render targets. Confirm the logged adapter name, IDs and LUID. Preserve the entire output and process exit status. No device run is implicit in the build.

~~~powershell
& "$work\replay.exe" --gpu 517
if ($LASTEXITCODE) { throw 'GPU differential failed' }
~~~

GPU correctness mode runs one scene once per arm. Require the five statistics rows and the final `verified=5 samples=0`. Measurement requires an explicit seed and one to three balanced blocks.

~~~powershell
& "$work\replay.exe" --measure 26783812 1
if ($LASTEXITCODE) { throw 'Balanced measurement failed' }
~~~

## Reading results

* The decimal seed is an unsigned 32-bit integer. SHA-256 covers each entire tightly packed little-endian array in order. The bank digest covers 262,144 bytes, the row digest 393,216 bytes and the expected image digest 4,194,304 bytes in top-to-bottom RGBA order. A verified measurement has compared the actual output to that image in full.
* Measurement warms all five arms on pass zero with the timestamp path active and discards those timings. Each block then rotates the sequence split, combined, native, cbv, indexed through five shifts and repeats with its reverse. Each arm appears twice in every position. Each directed pair of distinct neighbors occurs twice within pass boundaries. Compare arms on the same pass, retain all rows and check the final counts. One block requires 55 fully verified images including the five warmups and 50 timed rows.
* `cpu_ns` and `thread_cycles` cover dynamic packing, mapped writes, allocator and list reset, all binding and draw recording, timestamps and resolution commands, list close, submission and signaling. `upload_ns` is the CPU interval for the mapped writes including index conversion. It is zero for inline constants. `record_submit_ns` is the remainder. No time is assigned to a PCIe transfer from those intervals.
* Divide `direct_ticks` by the logged `timestamp_hz` for the GPU interval. The timestamps bracket heap, signature and pipeline selection, drawing and shading on one direct list. Query resolution, clear, readback and fence waiting are outside the GPU interval. Rows under 32 ticks are marked coarse. Retain them and avoid resolving small differences there. Keep CPU and GPU times separate. Pipeline statistics are collected only in correctness mode.
* Allocation fields come from GetResourceAllocationInfo. The fixture retains all five pipelines and the three upload resources simultaneously, plus the target, immutable bank allocation, readbacks, heaps and CPU inputs and oracle. The initial bank transfer uses a temporary upload resource once before testing. The table counts the per-arm dynamic capacity only. Descriptor increments, resource allocation sizes and root DWORD counts cannot establish physical residency, driver storage or command-buffer memory.

This fixture measures a serialized, fully resolved, VS+PS workload with frequent changes. It excludes real mesh shaders, guest decoding, PSO churn, cross-draw suppression, live resource resolution, padded reads, descriptor recycling, deferred hazards and in-flight contention. It cannot establish game performance, compatibility or native parity. Require independent validation of those behaviors in the integrated path.

## Independent receipt checks

The standard-library [Python verifier](../../translation_native_draw.py) scatters covered pixels per generated strip into a fresh zero image. It independently reconstructs every bank, logical input and expected RGBA image digest, verifies command and resource counts, checks the warmup and all arm orderings, and retains each observation. It reports medians of pass values and medians of paired same-pass ratios. It rejects coarse clocks and requires the exact committed buffer and target sizes of the original Windows fixture. A different allocation granularity needs its own validation. Preserve the binary, source hashes and successful process exit status separately. Transcripts only contain expected image hashes, so the GPU comparisons still depend on the executable checking the full readback.

Supply UTF-8 logs of individual runs with stdout and stderr merged. For the example seeds above, name them `cpu.log`, `gpu-01.log` and `measure-01.log` in one private directory. Run from the checkout.

~~~powershell
python -IB scripts/tests/test_translation_native_draw.py
python -IB scripts/translation_native_draw.py $work --mode campaign --cpu-seed 517 --seed 26783812 --blocks 1
~~~
