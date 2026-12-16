# One-queue vector scatter

This separate executable uses the [frozen sparse publication fixture](../README.md). Discovery06 failed grading and remains excluded. Its sealed metadata supplies only span sizes, ranks, offsets and order. Payloads are synthetic. The 32 selected lists deliberately concentrate small writes.

The 9,712 writes no larger than 256 bytes account for just 876,176 of 223,253,592 bytes. The 2,668 larger writes account for the other 99.6%. Test whether compute can keep the low command count of scalar scatter while transferring most bytes in wide, independent operations.

| Arm | DIRECT publication | Dispatches | Table bytes |
|---|---|---:|---:|
| B | Frozen scalar, 64 threads per entry | 87 | 393,280 |
| D | Frozen 2,668 CopyBufferRegion calls and scalar scatter for small writes | 34 | 155,392 |
| E | Original B packet and recorder, 128 threads per entry with unrolled four-DWORD transfers | 87 | 393,280 |
| F | One list-local table with four raw source roots and explicit source rank | 32 | 393,280 |

E keeps the original maximum 16 KiB entry. At that size each lane issues eight vector transfers in place of up to 64 scalar iterations. Small entries use one active lane per DWORD. F splits the same large entries into independent 4 KiB tiles without expanding the table. A group beyond the last tile exits before touching payload. Each active tile issues at most two vectors per lane. Tiny rows share groups of four 32-lane stripes. Each stripe can handle a second DWORD per lane. Correctness does not depend on the hardware wave width.

Both paths preserve DWORD-aligned byte addresses including 4, 8 and 12 modulo 16. A vector covers only four available DWORDs. One to three trailing DWORDs use individual accesses. F binds each source separately. A first pass counts tiny records and the second writes the two table regions directly. Both walks and mapped table publication are timed. The additional root descriptors, source branches, vacant groups and thread launches may cost more than they save.

## First executable and common controls

Use a fresh private directory outside the checkout for `$out`. Set `$trace` to the sealed PFCP0001 file. Run from the checkout root in an x64 Windows SDK shell.

```powershell
python -IB scripts/native/heap-copy/tiled/prepare.py "$out"
if ($LASTEXITCODE -ne 0) { throw 'Source receipt failed' }
cl /nologo /std:c++20 /O2 /EHsc /permissive- /W4 /WX "/I$out" "/Fo$out\tiled.obj" "/Fe$out\tiled.exe" scripts/native/heap-copy/tiled/tiled.cpp /link d3d12.lib dxgi.lib d3dcompiler.lib bcrypt.lib
if ($LASTEXITCODE -ne 0) { throw 'Build failed' }
& "$out\tiled.exe" --cpu "$trace" 20261216
if ($LASTEXITCODE -ne 0) { throw 'CPU preflight failed' }
```

`prepare.py` verifies SHA-256 of all three original sources after LF normalization. It inlines their local includes, retains the source through the original Fixture definition, adds one friend declaration, closes the namespace and writes a fresh `frozen.hpp`. Preserve that receipt, new source and executable hashes, complete logs and process exit statuses. The original benchmark remains unchanged.

For an approved idle test use **one** of `--gpu` for correctness or `--time` for preflight plus the bounded screen. Use the same seed and sealed trace. The original memory budget and readback costs apply. FXC compiles shaders in device modes.

```powershell
& "$out\tiled.exe" --time "$trace" 20261216
if ($LASTEXITCODE -ne 0) { throw 'Tiled replay failed' }
```

Require both the original sparse omission and the deliberately omitted terminal DWORD of a partial F vector. The CPU interval proof must reject each mutation. The device result must have exactly the predicted poisoned word. Check the entire initial image, every cumulative list prefix and each timed sweep. Each successful path uses DIRECT with the same publication fence signal per list, transitions back to COMMON and aliasing barrier. The original unused COPY lane is allocated and available for exceptional cleanup. Additional PSOs and roots outlive fixture retirement.

Warm order is BDEF. Measured orders are BDFE, DEBF, EFDB and FBED. Preserve slower rounds. Compare each candidate against both controls in each round using recording, GPU envelope and the sum of recording plus submission-to-fence QPC within the same sweep. Divide each counter by its own frequency. Never add GPU time to host time.

## Second executable with the runtime F shader

The private `heap-tiled-02` fixture keeps the original `frozen.hpp`, `tiles.hpp` and `kernel.hpp` byte for byte. [integrated.py](integrated.py) reconstructs `integrated.cpp` from the first driver and the [runtime HLSL](../../../../crates/larp-gpu/src/host/heap_tiles.hlsl). It embeds the exact shader bytes, routes F through `D3DCompile` with source name `larp`, no macros, entry `main`, profile `cs_5_1` and both flag words zero, and rejects any compiler diagnostics from E or F. E still uses `tile_kernel` with `PACKED=0`. The controls, recorder, inputs, guards and order are unchanged.

Use Python 3.10+ at the checkout root. `--check` verifies the frozen inputs and reconstructs all four source files in memory. The C++ sources and helper use canonical LF. The HLSL must match the original bytes including LF because the host includes it verbatim. To compare with the original private directory, set `$integrated` to that directory and use `--audit`. Neither mode runs a compiler or executable.

```powershell
python -IB scripts/native/heap-copy/tiled/integrated.py --check
if ($LASTEXITCODE -ne 0) { throw 'Integrated sources differ' }
python -IB scripts/native/heap-copy/tiled/integrated.py --audit "$integrated"
if ($LASTEXITCODE -ne 0) { throw 'Archived sources, command, receipt or executable differ' }
```

For a new build use MSVC 14.44.35207 Hostx64/x64 with the Windows SDK. Set `$fresh` to a **nonexistent** directory under an existing private parent outside the checkout. Leave implicit `CL`, `_CL_`, `LINK` and `_LINK_` options unset. The helper checks the compiler hash and the reconstructed files before and after compilation and writes the actual command and hashes into a fresh `integrated.json`. It never runs the replay.

```powershell
python -IB scripts/native/heap-copy/tiled/integrated.py --build "$fresh"
if ($LASTEXITCODE -ne 0) { throw 'Integrated build failed' }
```

The recorded command runs in the new directory using the resolved absolute path to `cl.exe`.

```text
cl.exe /nologo /std:c++20 /O2 /EHsc /permissive- /W4 /WX /utf-8 /I. integrated.cpp /link d3d12.lib dxgi.lib d3dcompiler.lib bcrypt.lib
```

| Original identity | SHA-256 |
|---|---|
| Generated integrated.cpp | `194c3fe769a3727cfa5b9e0b785ae255c6ff892955faea41a48a4edfcaa33d59` |
| cl.exe | `e87e78b3ef6580b75aebda843f8a22e874612d9f766344046551399f898eb226` |
| integrated.exe | `44f351a2372609d7db5d11bded37efd6ae88bab9423499c7f6170ee2af934077` |
| Runtime F object | `87165b70e5a2dac5afabb29cfe03a6b99f9e4d37e8cbfcfe1163fa47122b5d51` |

The original build omitted reproducible-link flags and did not pin every SDK and linker input. A new PE can have a different digest. Preserve the new receipt separately. A mismatch requires independent review before accepting a new binary. The archive audit and receipt checker continue to require the original executable.

For the original integrated replay, set `$runtimeObject` to the complete host-produced CSO and `$original` to the parent heap-copy-02 directory. Check the separate successful exit record for `integrated.exe --time "$trace" 20261216` and the matching device log. The earlier `device.log` without durable exit evidence stays excluded.

```powershell
python -IB scripts/native/heap-copy/tiled/check.py --mode time "$integrated\device-exit.log" --sha256 b8cce058338f139ddd196c15f94277b2449b4de5600790432781237d3eb261a2 --trace "$trace" --exe "$integrated\integrated.exe" --cpu "$integrated\cpu.log" --integrated-object "$runtimeObject" --control "$original\device.log" --control-sha256 c1701075b782a7cce25fcf0a8daef16647e837878222d5b8dcda30338a99569c
if ($LASTEXITCODE -ne 0) { throw 'Integrated replay receipt failed' }
```

The warning-free device process exited 0. Its four paired F vs B recording-through-fence reductions were 536.8, 654.7, 551.8 and 629.8 µs per 32 lists. The paired median change was −33.04% overall and −38.95% on the GPU. The F vs D GPU interval increased 15.01% in one round. Keep these comparisons specific to this synthetic payload and queue schedule.

## Optional host experiment

In a Windows replay build without diagnostics, use `LARP_HEAP_SCATTER=tiled` only for the device-checked shader on NVIDIA. The default is off. The scalar control remains `1`. COPY trace capture forces both off. A directly mapped heap also disables the tiled path. Keep early COPY recording and early staging reclamation off in comparisons. The ordinary late COPY pair can still be used when no pending scatter precedes it. Never run a title with an unverified shader to obtain these numbers.

The [host planner](../../../../crates/larp-gpu/src/host/heap_tiles.rs) requires a graphics prelude, mixed canonical spans with at least 64 tiny records, a single heap destination, no more than four staging sources and no more than 2,048 rows. It also requires aligned physical bounds on **every** bound source, including unused ranks. When all eight independently retired metadata partitions are busy, the existing ordered COPY path handles the upload. A successful scatter retains its inputs through graphics retirement. The existing alias barrier and graphics publication fence order following heap copies.

For an unscored diagnostic, `LARP_SUBMIT_TIMINGS=1` reports tiled bytes, issued lists, candidate refusals and opportunities blocked by a pending scatter. The latter count is taken before determining whether the two sets could have been paired. Compare with actual `late_heap_pairs` and ordinary COPY traffic. The offline fixture cannot establish actual adoption, full host planning cost, resident memory or contention with rendering.

To run the private host checks, set `LARP_TEST_HEAP_TILES` to the sealed PFCP0001 trace and `LARP_TEST_TILE_OBJECT` to a fresh absolute CSO filename outside the tree.

```powershell
cargo test --locked -p larp-gpu --features replay --lib -- host::heap_tiles:: host::scatter_range_tests host::copy_stream:: --include-ignored --test-threads=1
if ($LASTEXITCODE -ne 0) { throw 'Host tile checks failed' }
```

## First executable receipt audit

The checker requires the Python dependencies of the frozen verifier, including BLAKE3 and NumPy. The frozen source and binary digests are specific to heap-tiled-01. Supply the parent heap-copy-02 log for the scalar shader, clock and adapter instance check. Verify process exit separately.

```powershell
python -IB scripts/native/heap-copy/tiled/check.py --mode time "$out\device.log" --sha256 47f8be7ce913d6f0959c2272d4b4e7b63ea1e4c49459cf9415e216bbc687b811 --trace "$trace" --exe "$out\tiled.exe" --cpu "$out\cpu.log" --control "$original\device.log" --control-sha256 c1701075b782a7cce25fcf0a8daef16647e837878222d5b8dcda30338a99569c
python -IB scripts/native/heap-copy/tiled/test_check.py --device-log "$out\device.log"
```

The checker re-derives winning intervals from the reverse-paint parser, all tile and tail counts, source allocations, both negative words and the complete guarded image. It authenticates both new shader identities and the packed root. The archived F compilation reported X4000 twice for `read_one` and once for `read_four`. Only that exact 398-byte block including private path bytes, CRLFs and one terminal NUL is recognized between the packed root and F shader records. Different diagnostics, omitted messages or a different path require separate independent review. The warnings remain visible in the report and must be resolved before any integration.

In this four-round screen F had lower paired median serialized time than B and D across 32 lists, by 30.56% and 57.75% respectively. Its GPU envelope was 31.02% slower than D in one round. E had lower paired median serialized time than B and D by 13.98% and 39.49% respectively, with GPU time 1.39% above D. These measurements vary substantially. They support an isolated follow-up only.

A live design would still require the original canonicalization, fallbacks for additional ranks and incompatible batches, a complete writer join, staging and table holds through graphics completion, alias barriers, and publication only after actual queue submission. A later COPY fallback must wait for that signal. This committed-buffer fixture cannot prove live alias safety, concurrent rendering cost, or gameplay performance.
