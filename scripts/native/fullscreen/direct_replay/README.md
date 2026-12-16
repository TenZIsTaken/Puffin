# Sealed fullscreen draw comparison

This private Windows helper compares three pixel interfaces for one draw. The [original checker](../original/check.py) must already have replayed the original draw twice from the same seed. It remains a separate executable. This helper includes its frozen C++ reader and device, texture, target and PSO helpers in a separate translation unit. It does not change the capture, the title, the checker, any cache or any shader.

## What changes

| Arm | Pixel program and publication |
| --- | --- |
| A and D | Original 16,960-byte indexed replacement. Same PSO, pipeline state, tables and resources for both labels. Use the recorded high-bit FED displacements, t252 indices, heap slots and t253 shifts. |
| B | [Native fixed bindings](../../../fullscreen_reference.py), 15,744 bytes. Three aligned constant blocks, 23 contiguous SRVs and no table or heap-index operation in the PS. Exposure, frame and tone read from the aligned logical suffix of each input. |
| C | [Fixed bundle](../bundle.py), 15,984 bytes. Three aligned constant blocks, 23 contiguous SRVs and one b131 root constant with three byte displacements. Keep the shifted raw data exactly as A sees it. |

B is an independently compiled native specialization of the same grading arithmetic. It removes address translation from the pixel shader. C tests whether retaining the actual shifted buffers and providing the shifts separately costs more than B. Both candidates preserve the indexed original VS, its four b0 words, b128, texel, original static samplers, root flags, PSO fixed state, viewport, target shape and flags, scissor, blend factor, stencil reference and actual stride. All use a triangle strip with `DrawInstanced(3,1,3,0)`. The pixel arithmetic shares the reviewed grading source. The external captured output is therefore important. No whole-scene, full-renderer, per-frame or memory parity inference follows from this comparison.

The only supported physical input is the exact `PFGOR001` stream rebuilt by [check.stream](../original/check.py) from an authenticated `FS_PROBE_4` archive. Require the known indexed pipeline, original programs, one recorded submission, exact same-list twin, full resources for both stages, full-resolution R10G10B10A2 target, deterministic original replay and a changed image. The runner uses the observed width and height and rejects unsupported topology, unknown binaries, missing proof and alias conflicts. It never builds a replacement reference from a partial table. A second wire walk independently resolves the descriptor lanes and computes the sizes, raw suffix digests, biases and branch predicates. The C++ reader checks the complete stdin SHA-256 and six program or state pins before creating a device.

## Commands

Use a private output directory, a Windows x64 MSVC SDK prompt and a Python with `blake3`. Define `$py`, `$t` (private tests root) and `$out` (fresh build directory) first. Keep the reviewed Agility 620 runtime in `$out\D3D12` as with the original standalone checker. No shader build is needed. The helper pins the reviewed executable, D3D12Core, two candidate binaries and four original files. A fresh build with different PE bytes needs separate integrity review before use. Never change hashes to admit an unexamined file.

```powershell
$src = 'scripts\native\fullscreen\direct_replay'
cl.exe /nologo /std:c++20 /W4 /WX /permissive- /O2 /EHsc /utf-8 /Fo"$out\replay.obj" /Fe"$out\replay.exe" "$src\replay.cpp"
& $py -IB "$src\test_review.py"
```

Use the reviewed private `direct-01` programs, `original-03` executable and `direct-replay-01` comparison executable for the sealed experiment. These commands only audit the two original synthetic receipts, without executing either binary.

```powershell
$programs = "$t\direct-01"
$original = "$t\original-03"
$comparison = "$t\direct-replay-01\replay.exe"
$archive = "$t\pso-driver-01\05cd292cc696fdf441059380fb13e8e6"
foreach ($mode in 'legacy','filmic') {
    & $py -IB "$src\review.py" $archive $programs "$original\$mode.json" --fixture $mode
    if ($LASTEXITCODE) { throw 'original fixture receipt rejected' }
}
```

For a private CPU check of the C++ wire reader, add `--action cpu --exe $comparison --out $freshFile`. An explicit `--action verify` runs the offscreen comparison. Synthetic fixtures have their own magic and cannot be timed. Their oracle is the first DEFAULT A draw, checked against D, the historical change count and a regression digest. They do not supply independent physical reference pixels.

For a real capture, use the private directory containing the inventory, immutable inputs and original launch evidence. Keep `$proofDir`, `$results` and `$capture` separate. Require new output names and preserve all receipts, stdout, stderr and exit codes. First use the unmodified original-only executable. Check its receipt independently and retain its SHA-256 in lowercase as `$originalPin`.

```powershell
$receipt = "$proofDir\original.json"
& $py -IB "$src\..\original\check.py" $capture "$original\original.exe" --out $receipt
if ($LASTEXITCODE) { throw 'unverified original draw' }
```

Next audit and, in a coordinated correctness window only, check the comparison. The original receipt, PSO, input digests and launcher evidence are recomputed before and after execution.

```powershell
$inputArgs = @($capture, $programs, $receipt, '--receipt-sha256', $originalPin)
& $py -IB "$src\review.py" @inputArgs
if ($LASTEXITCODE) { throw 'physical proof rejected' }
$verified = "$results\verify.json"
& $py -IB "$src\review.py" @inputArgs --action verify --exe $comparison --out $verified
if ($LASTEXITCODE) { throw 'comparison rejected' }
```

Only a pre-reviewed physical verification receipt on this same executable and exact input set can precede an explicit timing experiment. Preserve its lowercase SHA-256 as `$verifiedPin`. No automatic launch or retry is scheduled.

```powershell
& $py -IB "$src\review.py" @inputArgs --action measure --exe $comparison --prior $verified --prior-sha256 $verifiedPin --out "$results\measure.json"
if ($LASTEXITCODE) { throw 'timings excluded' }
```

## Accounting and refusal rules

* Both controls and candidates use immutable DEFAULT inputs. Shared physical SRVs are deduplicated by proven slot and full view bytes. Retain a separate aligned DEFAULT buffer only for each unique nonzero-shift B raw view. Never use a rounded-down descriptor base, change any sample or chase a GPU address. Keep all upload resources until the input fence completes. Textures retain their resource dimensions, format family, selected mip, array range or volume depth and exact texel values. The VS-only path uploads its sole proven texel. Buffer views use a new base with the entire captured range and the same element semantics.
* One non-visible shadow and one visible heap supply all descriptors. A and D retain all original slots. B and C use disjoint low ranges, 1 through 23 and 24 through 46. No active original slot overlaps either range. B and C copy 23 CPU descriptors in one call apiece and publish the same VS descriptor independently. No GPU-visible descriptor is a CPU copy source. Their PS CBV data lives at offsets 0, 1536 and 1792 of one 2048-byte block. A and D retain sparse FED offsets and the 8 MiB shift buffer. All programs receive the same logical bytes.
* `memory.arms` gives A/D, B and C logical inputs and per-resource allocation requirements. The figures include shared dependencies in each arm. `default_input_union` counts each actual private allocation once. `retired_staging` is the sum of upload allocation requirements through the setup fence. Target, upload seed and readback sizes are per target. One control target stays live. Four more are added only while measuring, plus the timestamp readback and a query heap. Descriptor capacities and increments are recorded separately. These are replay allocation requirements from `GetResourceAllocationInfo`, excluding opaque heap, driver and PSO bookkeeping. Shared FED, descriptor and shift infrastructure can be amortized in a running title. The figures do not measure physical residency, process commit or actual per-frame translation overhead.
* Setup QPC includes preparation of all three variants and its fence. One-time publication QPC spans the CPU descriptor copies plus handle lookup. It is cold, fixed order and potentially below timer resolution. No recurring materialization or live engine compilation claim is supported.
* The no-draw copy must equal the seed, a corrupted expected byte must produce one difference, and wrong-offset draws at slots 0 through 2 must preserve the entire seed in every arm. The actual draws must change the target, have spatial variation and agree on every byte. Physical A must equal captured `after.bin` before either candidate is checked. All preflight and postflight arms and every timed output are checked. There is no tolerance.
* Measurement uses eight four-draw blocks, two balanced orders per position and every distinct within-block neighbor pair twice. The schedule is ABDC, BCAD, CDBA, DACB, DACB, CDBA, BCAD, ABDC. A and D use identical PSOs. Each list is fenced. Each temporal slot receives an independent full target seed and readback. Timestamp endpoints surround heap/root, PSO, VS/PS bindings, blend, stencil, IA and the draw. CPU recording QPC excludes query commands. Target setup, diagnostic readback, resolves, calibration, waiting and validation lie outside the individual intervals. Driver overlap with surrounding work remains possible.
* Retain every raw QPC and GPU timestamp, calibration brackets, frequency, submission bracket, order and fence. Reject absent, unordered, unresolved or clock-inconsistent samples. Ratios divide the first named arm by the second within each block. Inspect A/D dispersion alongside A/B and C/B. Eight blocks on one captured draw are a mechanism check only. A credible performance comparison also needs controlled clocks and pressure, multiple independent images, repeated sessions and a representative integrated workload.

## Fixture evidence

On the reviewed device, the two synthetic 257 × 193 original receipts and the matching sealed comparison both passed. Legacy changed 197,064 bytes and filmic changed 197,782. Each full target has 198,404 bytes. A/D, B and C all agreed. The single-byte corruption and wrong-offset tests behaved as required. The two immutable fixture stream SHA-256 values and the branch-specific output SHA-256 regression checks are pinned in the tests and reader. The three DEFAULT input requirements were 15,073,280, 6,619,136 and 6,619,136 bytes in these fixtures. The difference predominantly reflects the standalone shift buffer. Neither fixture establishes physical capture correctness or timing.
