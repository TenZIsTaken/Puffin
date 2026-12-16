# Direct grading descriptor table

This isolated experiment compares four pixel programs on the [standalone synthetic fixture](../standalone/README.md). B uses the reviewed [bundle program](../bundle.py). A, C and D keep their original resources, PSOs and binding code. The unchanged FSP1 files still contain a three-CBV predecessor. The parent fixture creates that PSO during setup but the experiment never issues it.

| Arm | Binding used for the draw |
| --- | --- |
| A | Original replacement, inline constant bytes and dynamic heap indices |
| B | Direct 23-SRV table, three original CBVs and one packed shift constant |
| C | Compact index packet and original shifts |
| D | Native fixed layout with aligned starts of the same logical bytes |

The independent variable is the binding mechanism for this synthetic grading workload. The screen is a 2560 × 1440 triangle at seed 517 with an RGBA16F target, identical texture contents and point/linear clamp samplers. Neither measured GPU times nor CPU preparation times represent a complete game frame.

## B layout and ownership

* Pixel-visible b128, b129 and b130 in space 1 bind the same constant resources as C. The program uses 1,360, 80 and 64 bytes.
* b131 in space 1 is a single 32-bit root constant. Bytes 0, 1 and 2 carry the original exposure, frame and tone byte shifts. The high byte is zero. The challenged packet uses 4, 12 and 8, giving 0x00080c04. The corresponding minimum extents including shifts are 8, 1,536 and 64 bytes.
* One version 1.0 SRV range provides t0 through t22 in space 2. The first three views are raw with unmodified bases and extents. All 23 use the original descriptor recipes and resource objects. The first-party SDK comparison in bundle.py audits the resource types, reads and address expressions. All three static sampler registers in space 0 retain their original settings.
* Only a private CPU-only heap supplies descriptors to CopyDescriptors. The original SRV writer creates those descriptors once. Each draw gathers 23 singleton handles in the original lane order. For the wrong-scene control only, lane 3 reads the compatible blur view instead. Published handles and backing resources live through every submission.
* A fresh contiguous range is acquired before recording any draws in a list. The eight ranges start at slots 72, 95, …, 233 in the unchanged visible heap, clear of the fixed copies and inline data descriptor. Each range retires at the next submission fence. Reuse requires a completed fence and no current-list ownership. Liveness in an asynchronous production allocator would need a separate proof.

## CPU reproduction

Use an x64 Windows SDK developer shell with Python and blake3. Set $compact to the frozen standalone input directory, $sdk to the private reviewed bundle directory and $out to a fresh directory. The generator copies only the five input files and the bundle sidecar. It requires exact identities and refuses to replace an input.

~~~powershell
$src = 'scripts\native\fullscreen\direct'
python -IB "$src\generate.py" $compact $sdk $out
if ($LASTEXITCODE) { throw 'Input verification failed' }
cl.exe /nologo /std:c++20 /W4 /WX /permissive- /O2 /EHsc /utf-8 /Fo"$out\compare.obj" /Fe"$out\compare.exe" "$src\compare.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
if ($LASTEXITCODE) { throw 'Build failed' }
foreach ($mode in 'legacy','filmic') {
    & "$out\compare.exe" --check "$out\$mode.fsr"
    if ($LASTEXITCODE) { throw 'CPU preflight failed' }
}
python -IB "$src\test_direct.py"
~~~

The C++ CPU path checks the unchanged pack and all linked program hashes. It also checks each missing descriptor, each lane replaced with its successor, both nominal and wrong-scene mappings, raw prefix and extent requirements, all 32 single-bit shift mutations and the inherited 24 packet mutations. It opens no device.

## Coordinated device check

Use a separate receipt directory. Set $blocks to 0 for untimed preflight or a planned 8, 16, 24 or 32. Each timed invocation first performs the full preflight itself. A nonzero block count runs the four fixed orders ABDC, BCAD, CDBA and DACB against matching all-A controls, preserving order and all samples. Run each mode once per planned process.

~~~powershell
foreach ($mode in 'legacy','filmic') {
    $params = @('--run', "$out\$mode.fsr")
    if ($blocks) { $params += "$blocks" }
    $json = & "$out\compare.exe" @params 2> "$receipts\$mode.err"
    if ($LASTEXITCODE) { throw "Failed $mode" }
    $json | Set-Content -Encoding utf8 "$receipts\$mode.json"
}
python -IB "$src\verify.py" $out "$receipts\legacy.json" "$receipts\filmic.json" --blocks $blocks
~~~

Add --reference followed by the earlier FSR1 directory to cross-check those receipts. The verifier always requires the two output hashes and all five control responses from compact-decision-01. It validates the complete timing schedule, ordered descriptor destinations, planned retirement values and all CPU samples. Binding readback checks the original and altered tables, shift buffer and compact packets. Full-image comparisons check the effective direct table, including its altered scene and four constant mutations. D3D12 descriptors themselves are opaque.

At eight blocks each process checks 112 images and records 24 CPU packing samples including 8 for B in measured blocks. GPU timestamps bracket PSO and root selection, setters and one draw. Clears, copies, CPU work and readback lie outside the timestamp intervals. They can still affect clocks, cache state and ordering. A submission contains four checked images, with copies between draws and a wait after the block.

QPC brackets each B gather and packed shift check, then CopyDescriptors. Report all per-draw CPU samples and the subset paired with timed blocks separately. A zero tick count is retained. QPC overhead, hot fixture handles, descriptor adjacency and a tiny fixed ring limit interpretation. The fence query, initial CPU view publication, resource discovery, production lifetime checks, other arms' CPU costs and any title-side updates are outside this measurement. The CPU and GPU intervals cannot be summed to predict throughput.

## First device decision

In direct-decision-01 both eight-block receipts passed, including FSR1 companion checks, 112 images, 24 ring publications, 32 clock readings and 16 budget observations per mode. The table shows GPU medians in µs and paired differences in elapsed time. The CPU column gives median total preparation µs for the eight timed B draws, measured separately.

| Mode | A | B | C | D | B vs C | B vs D | CPU |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Legacy | 223.312 | 107.472 | 102.704 | 105.936 | +4.60% | +1.30% | 4.10 |
| Filmic | 398.368 | 180.960 | 234.704 | 179.664 | −22.57% | +0.77% | 5.95 |

Legacy B was slower than C in every block. Filmic B beat C in seven of eight blocks. The paired filmic differences for B versus C in ABDC, BCAD, CDBA and DACB order were −21.49%, −22.57%, −23.98% and +15.25%. Retain the 364.032 µs direct sample in block 3 and the 690.432 and 824.096 µs original samples in the C position in control blocks 5 and 7. The maximum absolute all-A B versus C deviation reached 51.72% in filmic. These observations motivate further investigation of direct filmic bindings. One process per branch and substantial order effects leave sustained advantage unresolved.

SHA-256 of the legacy receipt is `d64e535456a47738e7fdc84132ad74a5578697c74d19cb73877fe4e69e44149a`. The filmic receipt is `bf2c90533804fbcf2dab2abf7f03993202f998efffb2c2b84d17a5c95657ee9b`.
