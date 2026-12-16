# Fullscreen binding experiment on Windows

This is a private, standalone D3D12 replay for one **synthetic** draw. It compares the checked-in [post-process replacement](../../../shaders/replace/7c649c422f6208e4.pixel.hlsl) to an independently arranged native resource layout. Both arms keep the replacement's grading math, branches, sampling and output signature. The workload tests the binding strategy in isolation. It cannot establish a native engine ceiling, the cost of the original console shader or whole-game overhead. No output belongs in Puffin's shader cache or replacement folder.

## Reproduce

Run in an x64 Visual Studio developer shell from the checkout with C++20, Windows SDK 10.0.26100, DXC on PATH and Python 3.11 or later. Use fresh scratch directories outside the repository. Generate packs locally. Only run trusted packs generated from the reviewed shader. The checksum detects corruption and does not authenticate shader code.

```powershell
$src = 'scripts\native\fullscreen'
$work = Join-Path $HOME 'PuffinLab\fullscreen-replay'
New-Item -ItemType Directory -Path $work
cl.exe /nologo /std:c++20 /W4 /WX /EHsc /O2 /utf-8 /Fo"$work\fullscreen.obj" /Fe"$work\fullscreen.exe" "$src\replay.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
$env:PUFFIN_FULLSCREEN_EXE = "$work\fullscreen.exe"
python -IB -m unittest discover -s scripts/tests -p 'test_fullscreen_*.py'
Remove-Item Env:PUFFIN_FULLSCREEN_EXE
python -IB "$src\pack.py" "$work\small" --seed 517
python -IB "$src\pack.py" "$work\full" --size full --seed 517
foreach ($grid in @('small', 'full')) {
    foreach ($mode in @('legacy', 'filmic')) {
        $file = "$work\$grid\$mode.fsr"
        & "$work\fullscreen.exe" --check $file
        if ($LASTEXITCODE) { throw 'Pack validation failed' }
        & "$work\fullscreen.exe" --run $file
        if ($LASTEXITCODE) { throw 'Pixel validation failed' }
    }
}
```

The high-performance hardware adapter must support shader model 6.6. Preflight uses a synthetic fullscreen triangle, both grading paths in separate packs, three synthetic clamp samplers and a single RGBA16F render target without depth, blending or MSAA. The smaller 257 × 193 case has padded readback rows. The 2560 × 1440 grid matches the observed fullscreen draw dimensions. Inputs include two full-resolution fields, tiled textures, one-dimensional curves, 3D lookup and exposure grids, 32 noise slices, mutable grading data frozen at pack creation, two typed buffers and three raw ranges. All textures have one mip. The synthetic data is deliberately structured and can affect caches.

The first draw's output must be finite, vary across the image and contain no clear sentinel. All subsequent draws must match every half-float bit of that image. A separate immutable descriptor table deliberately substitutes the blur input for the scene in the negative control. That draw must differ. The check ignores row padding.

## Timing and interpretation

Keep control and candidate in one process and rerun across processes. Record GPU, driver, shader hashes and system telemetry. Close unrelated GPU workloads first. Use PowerShell 7 for UTF-8 output.

```powershell
foreach ($mode in @('legacy', 'filmic')) {
    $file = "$work\full\$mode.fsr"
    $result = "$work\full\$mode-run1.json"
    & "$work\fullscreen.exe" --run $file 16 | Set-Content -Encoding utf8 -Path $result
    if ($LASTEXITCODE) { throw 'Measured replay failed' }
    python -IB "$src\summarize.py" $file $result --blocks 16
}
```

An optional even block count from 8 through 128 adds four warm blocks and interleaved A/A and A/B blocks. Even block labels are ABBA, odd labels BAAB. In A/A every slot runs A, including the B-labelled positions. Each direct-queue timestamp pair brackets root signature and pipeline selection, descriptor and constant binding, and the draw. Upload, descriptor creation, clearing, readback and CPU comparisons are outside. The latter can still perturb clocks, caches and residency. The verifier checks every slot and emits results only after all comparisons succeed.

The parser checks pack identity, program hashes, expected sample count, phase ordering and controls. It uses [the GPU replay statistics](../../replay_stats.py) to bootstrap the median block change within order and compare the interval and both order medians with the A/A p95 absolute change. NVML clock samples are taken immediately before and after each **block submission** on an unambiguous single NVIDIA adapter. Zero denotes unavailable. DXGI reports local process usage and budget after each block. These cannot establish per-draw clock balance. Every single-process result remains inconclusive.

## Layout

[The generator](../../fullscreen_reference.py) checks the line-ending-normalized source digest. A uses the release DXC settings and the original bindless interface. The `translated` file name in scratch denotes that existing hand-written replacement. B has 23 fixed SRVs and three native constant buffers. It resolves each originally shifted raw range into independent, 16-byte-aligned immutable storage before drawing. Both variants use the same logical bytes. This excludes any cost of converting an existing producer or maintaining two live layouts. CBV allocations are rounded to 256 bytes. A cross-row load at offset 44 explicitly combines the fourth lane of row 2 with the first three lanes of row 3.

`FSR1` is little endian. The header holds the magic, filmic flag, width, height and seed. Three length-prefixed DXIL containers follow in VS, A, B order. Each of 26 records stores six dwords (kind, table index, width, height, depth or slices, payload length) and tightly packed data. A payload SHA-256 covers all preceding bytes. The reader enforces a 96 MiB cap, fixed shapes and descriptor indices, and complete payloads. It rejects extra bytes. The renderer uses device-reported footprints, 256-byte row pitch alignment and 512-byte placement alignment, including each array subresource and each 3D depth slice.

## Isolated variants with Puffin's root layout

The two `FSP1` variants retain the three shifted raw views, user constants and samplers. The first uses `b128..b130 space1` for the three constant buffers. The second additionally moves 20 typed views to `t0..t19 space2`. The sidecars are generated from the same checked binding map. The initial standalone `FSR1` layout cannot be dropped into Puffin. Neither trial shader is installed by these tools.

```powershell
python -IB "$src\variants.py" "$work\variants01" --size small --seed 31
python -IB "$src\variants.py" "$work\variants02" --size full --seed 0
foreach ($grid in @('variants01', 'variants02')) {
    foreach ($pack in Get-ChildItem "$work\$grid" -Filter *.fsr) {
        $result = & "$work\fullscreen.exe" --run $pack.FullName
        if ($LASTEXITCODE) { throw 'Variant preflight failed' }
        $result | Set-Content -Encoding utf8 "$work\$grid\$($pack.BaseName)-result.json"
    }
}
# Point $baseline at an offline copy of the complete original shader-replace pack.
foreach ($variant in @('cbv', 'cbv-typed')) {
    python -IB "$src\stage.py" $baseline "$work\variants01" "$work\variants02" $variant "$work\trial-$variant\shader-replace"
    if ($LASTEXITCODE) { throw 'Pack preparation failed' }
}
```

`FSP1` inserts two dwords after the seed for the variant (1 or 2) and inline-CB flag (0 or 1). Arm B is an experimental binding strategy. The field named `native_sha256` in the shared result schema identifies B. The stage tool verifies all eight preflights per variant against the payloads, sidecars and baseline. It requires identical candidate hashes across grids and identical images between separate and inline CBs, then creates a fresh directory with the rest of the baseline unchanged. It cannot validate the guest's actual views or shader eligibility.

On 2026-12-15, all 16 hardware preflights passed on the RTX 5070 Ti. Each combination of grid and seed, grading path, constant layout and promotion mode matched the original RGBA16F output exactly. Negative controls exercised scene substitution, main dither, filmic jitter, display mode and the cross-row legacy sRGB vector, including unchanged outputs in inactive paths. These were correctness runs only.

All 14 offline tests passed with the C++ reader enabled. The private trial pack inventories verified 197 files for `cbv` and 198 for `cbv-typed`. SHA-256 for the original pixel program was `3f8f6d98b5080bb337212e0bde2cf40dd069fbb05be940c1905b0864f3c0258c`. Candidate hashes were `d19bd15493e848942477799f91ff90e70df2492ec2e47ab87d59b4b3e2be0faa` and `6cb9e3c5baac73770101b6670536e4f5fde29481dd06c210f2e0273b8a505411` respectively. The original directory remained read-only. An independent PSV0 table audit checked all 6 original declarations and 9 or 29 candidate declarations including register bounds, spaces and typed dimensions.

## Private original-draw inventory

Use a Windows build with `--features replay` and the **unmodified** baseline shader pack. For an unscored run set `LARP_FULLSCREEN_CAPTURE` to an absolute new directory ending in `.fsprobe` under a private existing parent. `LARP_FULLSCREEN_AFTER` is the minimum number of presents already observed at recording time (default 120). Clear both variables for any measured run. The recording-time count can differ from the final presentation sequence.

The first matching direct draw consumes the request, including when rejected or abandoned. The probe checks the active host PSO, root, original shader digest prefix and size, query state, target and render layout. It reads one uncompressed single-sample, one-mip, single-slice color target up to 4096 × 2160 before and after the same draw. Each copy restores the render layout. The target readbacks together hold at most 135 MiB. A further 104 bytes record 26 words from the bound table buffer when that buffer can be resolved to a unique live scratch chunk. Files are written after the host fence. Never check in or share these private files.

```powershell
python -IB "$src\inventory.py" "$work\gameplay.fsprobe"
```

The inspector checks the original shader pair, draw shape, sizes and lookup offsets, and reports SHA-256 digests of the tightly packed images. The optional Python `blake3` module verifies the recorded BLAKE3 hashes. The summary indicates when this verification is unavailable. CPU descriptor observations may change before submission. The probe deliberately does not read the entire mutable shift table. Its output lacks authoritative raw shifts, held view identities, shader inputs and exact vertex and pipeline reconstruction. No replay reader accepts it. Even a complete future capture must independently reproduce the original result before candidate comparisons.

`LARP_SHADER_REPLACE` selects a whole replacement directory. Future runtime tests require an isolated, independently warmed cache per pack, enabled binding promotion, a successful root-signature fit and confirmation of the actual selected shader and declarations. A driver refusal or fallback invalidates a trial. Resume the unchanged baseline for control runs. No live trial is justified by these synthetic results alone.

## Same-list control and CBV diagnostic

With the original pack still selected, a replay build can test the exact three-CBV program against the same active title draw. Set `LARP_FULLSCREEN_CAPTURE` to a new private `.fsprobe` directory as above. Also set `LARP_FULLSCREEN_TWIN` to the absolute path of the validated `trial-cbv\shader-replace\7c649c422f6208e4.pixel.dxil` file. Keep the ordinary shader-replace directory in use. The diagnostic accepts only the specific original and candidate BLAKE3 digests in [grade.rs](../../../crates/larp-gpu/src/pipeline/host/grade.rs). Omit all capture, twin and after switches for scores.

The candidate has its own PSO and an extended signature with the complete original prefix. The original root, placement, sampler state and pipeline are unchanged. Reject masked, lean, replacement-vertex, writable, blended, depth/stencil, unsupported target or ambiguous binding cases. Require three inline constant views with room for 85, 5 and 4 full rows. Use aligned GPU addresses where possible. For an unaligned input make a list-local GPU copy from the fed heap. Preserve every existing descriptor and raw lookup. Replay on a private texture initialized from the actual target separately for each draw. The control reuses the exact active PSO. The trial changes the pixel program and appends three constant buffer views. Restore the title's render target, PSO, root and arguments before the title draw. A valid inventory can still have a declined comparison.

Before recording the trial, require each constant word to match the CPU list placed for the original stage in the actual bound scratch chunk. Reject changed records and ambiguous table substitutions. The [reader](inventory.py) needs Python with `blake3` to verify the four tightly packed images. Use `python -IB scripts/native/fullscreen/inventory.py <path.fsprobe> --require-twin`. It rederives all 26 lookup offsets and checks the three inline words against the recorded guest views, heap base and actual GPU table words. It refuses an unchanged target or a mismatched control. A trial mismatch returns a failing exit code and its hashes. Retain both failures and successes. The one-shot capture can hold up to four full-size readbacks and a private color image. At 4096 × 2160 × 8 bytes these add up to 337.5 MiB before other allocations. Never use this process to score memory or time.

An isolated offscreen check on 16 December passed all 1,235 pixels across five scissored images. A deliberate substitution of the first CBV changed red only inside the scissor. The original target retained the white clear until its own draw and then matched the control. This tests D3D12 root restoration, target binding, seed copies and padded readbacks with simple shaders. It supplies no evidence about title inputs, real image equivalence or speed. Run in the isolated SDK environment with `cargo test --locked -p larp-gpu --lib --features replay -- hardware_grade_twin_restores_original --ignored --nocapture --test-threads=1`.

This diagnostic shares live resources. It cannot show whether a different scheduling order would be correct or reproduce the draw independently. The original capture remains incomplete and the independent replay requirements below still apply.

## Required live capture work

1. Gate a one-shot diagnostic on the exact vertex `7affbd5bbaa830f3` and pixel `7c649c422f6208e4` pair, after successful bind and before the direct draw in `draw.rs`. Verify count, base vertex, instance range, topology, predicates, effective PSO, target write mask, blend, depth, stencil, sample settings, viewport and scissor. Save the actual vertex shader, its data dependencies, root signature and sampler descriptions. Reject unsupported states.
2. Retain the final A/B table placements from `stage_lists`, the pixel root dwords and the actual `t252` list and `t253` shift data. Read the GPU-visible words and shifts in execution order. Cross-check the association with immutable descriptors held through the submission. `resolve_slots` expects 12 dwords and maps keyed by dword index. It rejects ambiguous nulls, unaligned offsets and clamping. It does not verify descriptor lifetimes.
3. Save exact resource and view descriptions, component mappings, all reachable mip, slice and plane payloads, and GPU-visible raw and constant ranges. Use `bindings.json` to enumerate 18 texture SRVs, two typed buffers, three raw buffers and three CBVs. Preserve row pitches, array ordering, format and subresource metadata. Require title data availability through normal fences. Refuse aliases, residency uncertainty, partial captures, cropped input, unresolved descriptor changes or unverified queue ownership. Existing `passrec` alone cannot establish this contract.
4. Capture the target immediately before and after that draw and restore original resource states. Keep copies outside title queries. Retain resources until completion, tie the record to the submitted list and frame, and discard failed or repeated recordings. Use a new wire version for actual captures. Reproduce the observed output with A before comparing B. Require exact results across held-out saves, phases, SDR/HDR settings where available, then verify live appearance and frame timings independently.

### Follow-up design for a complete capture

The current `FS_PROBE_1` target copies and table words are an inventory. The following constraints apply to the proposed next experiment. No additional input copies or PSO retention run today.

* Retain only the matched pair's successful graphics description in `pipeline/host.rs`. Preserve `root_blob`, both actual `code_bytes` slices and field-by-field values from the final host PSO after fallback selection. Avoid serializing raw COM pointers, structure padding, cached driver blobs or the abbreviated state string. Refuse unhandled input layouts, extra stages, depth bounds and unknown dynamic state. Include the actual vertex arguments, viewport, scissor, topology, active root indices and static samplers. A procedural synthetic triangle is insufficient.
* Resolve coherent guest records under the active view heap with `descriptor::stage::find` while `Live::serial()` is nonzero. Its `Taken` borrows data only within that bind. Clone only validated source resources into the recording's keeps, and retain plain values for the report. No deferred closure may follow a guest pointer or a borrowed staged view. Reject aliases, casts, twins, mutable or missing identities and out-of-range slots. Check real views after format and mip adjustment, including swizzles and nulls. An entry's guest index, type and slot shape alone cannot prove its current contents.
* Obtain inline constants from the existing `heapfeed::card_buffer` and `copy_holding` matching the immutable raw heap view. Check origin, length, aligned offset, required shader coverage and high-bit encoding. Do not call the lazy view maker to infer what was bound. A separate dynamic CBV needs the actual staged buffer and offset from its raw view publication. A second lookup by guest address is insufficient. Resolve typed and raw ranges from the held descriptor and `Taken::answer`, checking element offset, count and physical bounds.
* Copy exactly the three shift words for validated raw slots from the retained `t253` resource. Require the GPU's `t252` words to equal those slot numbers when they land, then check shifts against the recorded bias and every shader access. A changed slot voids the entire capture. Use GPU copies into private readback storage. Never load from a write-combined CPU mapping. Never dump unrelated heap regions.
* Only issue a texture copy when resource and layout are proven before recording. `HostList::last_use` folds all reads into `TEXTURE_READ` including depth. `layout_of_now` starts from submitted state and may miss another recorded list still ahead of this one. Require an explicit current-list transition covering every copied subresource with copy-readable layout and scope, or prove an invariant resting state. Reject unknown ownership, cross-queue writes, undefined reads, partial residency and unresolved overlap. Copy the exact selected mip, slice and plane range using the device's footprints and checked row and slice strides.
* Preflight all ranges and bounded allocations before extra commands. Proposed initial bounds are 256 MiB including the two target readbacks, 512 copied subresources, 26 logical pixel inputs, two stage payloads and one matched recording per process. Reject overflow, excess, repeat submissions, reset before submission, incomplete fences and device loss. Keep GPU references through the recording's final use and expose only copied bytes after fence completion. Avoid timing this run.
* Validate an independent reader using deliberately stale indices, missing subresources, alias conflicts, shifted rows, altered constants and wrong sampler settings. Validate the original against both captured target images before candidate replay. Reconstruct the original high-bit addressing exactly. A dense virtual heap, sparse mapping or compact rebasing can change the measured cost, so report that choice and check the original separately before drawing performance conclusions.

## First machine validation on 2026-12-15

On the RTX 5070 Ti (driver 621.24), DXC 1.9.2602.17 produced a 16,960-byte A program matching the private gameplay build's replacement byte for byte. B was 15,744 bytes. Static DXIL counts changed from 26 direct heap handle creations to zero, 79 raw loads to six, and one constant-buffer load to 45. Both programs had 66 branches, 19 sampling operations, five texture loads, three typed buffer loads and four output stores. These counts include code paths that may never execute.

The CPU checks passed all eight tests including the native pack parser, which rejected malformed indices, dimensions and lengths even after checksums were recomputed. The first hardware validation used the following packs (seed 517). All four passed exact pixel checks, each with a rejected negative control.

| Grid | Grade | SHA-256 of tightly packed output |
| --- | --- | --- |
| 257 × 193 | Legacy | `75874bf5ba06395729cd12478a92be9ed7d3290cf91eb75c4c6e97d4d64d8acb` |
| 257 × 193 | Filmic | `97990928a2f0ece5cce7e623a2cb12c5afa62560291081604fa59084febe3cee` |
| 2560 × 1440 | Legacy | `4077b4b6965c21186e4b323850a9a03ebdcfb37b20a2e5749410285fcca4c4e1` |
| 2560 × 1440 | Filmic | `fcee64c95f9f495f002481a637eb55be770db5464a6d4790ab5ba07d58aa9153` |

### Full-resolution pilot

Six new processes ran 16 A/A and 16 A/B blocks each with seed 517. The launch order was filmic, legacy, legacy, filmic, filmic, legacy. The 768 measured draws all passed the same exact image comparisons, and all six negative controls differed. Each A or B value is the median draw duration in the A/B phase of one process. The interval is a 95% stratified block bootstrap within that process. It cannot measure uncertainty across machines, titles or independent captures.

| Mode and run | A (µs) | B (µs) | Paired change | Interval | A/A absolute p95 | Clock range (MHz) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Filmic 1 | 406.352 | 179.120 | −55.72% | −55.89 to −55.57% | 1.62% | 1260–2677 |
| Filmic 2 | 404.400 | 179.840 | −55.80% | −55.94 to −55.62% | 2.64% | 2610–2692 |
| Filmic 3 | 404.816 | 179.856 | −55.70% | −55.88 to −55.49% | 1.64% | 2587–2677 |
| Legacy 1 | 224.720 | 106.096 | −52.77% | −52.87 to −52.44% | 39.79% | 2602–2655 |
| Legacy 2 | 224.304 | 105.344 | −52.77% | −52.90 to −52.73% | 3.96% | 2587–2640 |
| Legacy 3 | 224.656 | 106.256 | −52.89% | −52.97 to −52.75% | 35.87% | 2595–2640 |

Each interval and both order medians cleared its A/A noise floor. All 64 clock endpoints and 32 budget samples per process were present. Local usage peaked at 0.705% of budget. No outliers were removed. The first filmic run includes a clock ramp and two legacy controls have high dispersion. Repeated raw direction supports testing a compatible binding change in Puffin. The comparison is inconclusive for live performance because the bindings, workload, real-time resource construction, shaders and scheduling can differ. No timing above is a frame-rate or game parity estimate.

Local logs are under `PuffinLab/fullscreen/full01/run-{1,2,3}-{filmic,legacy}.json`. Payload SHA-256 values are `5bc10906ad7f6ee9b3407d445c13b6b55f7a5f27d8bcb1b35954404dfcade582` (filmic) and `db0e0699e590a98dfd97d2d1f0b550cdb84a6e3b672d3caf442d63ce4bb514fd` (legacy).
