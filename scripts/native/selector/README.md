# Selector decision replay

Run one isolated software change on sealed shader inputs. The scalar kernels contain the 26-branch decision from 5cf0, cross-checked against 940c. The paired kernels contain the two voted regions from be6c. See the [export procedure and static proof](../../../docs/windows-selector.md) for the private SDK capture and comparison to full programs. The public code carries no extracted constants, captured shaders or raw game resources.

| Arm | Code |
| --- | --- |
| A and D | The same original decision kernel, same PSO and bindings |
| B | The corresponding production scalar or paired table rewrite |
| C | A separate optimized DXC build of [native.hlsl](native.hlsl) |

[prepare.py](prepare.py) evaluates both original scalar control-flow graphs on every legal key, audits the reviewed full voted trial, compares their entire domains, then emits a private HLSL include. C never reads the fixture table or loads arbitrary key data from a title. Its input is exactly the same set of synthetic records as A, B and D. C takes advantage of the logical input contract to avoid consuming disabled carried keys. On the paired path it loads the participation word before subsequent reads. The physical skip avoids six more DWORD loads in C. The two translated kernels have three four-word reads before the skip. That difference is part of the native algorithm. Only A versus B isolates the compiler rewrite.

## Build and verify

Use a native Windows x64 SDK and MSVC prompt with Python and DXC. The pinned hardware is the 10de:2c05 wave32 device and the signed Agility 620 D3D12Core in the executable's private D3D12 directory. Preserve output file hashes and exit statuses. Keep all input and output directories private. Use a fresh build directory outside the repository.

```powershell
$src = 'scripts/native/selector'
$control = "$t/observed-01/adaptive-01"
$wave = "$t/wave-trial-03"
$f = "$t/selector-fixture-01"
$out = "$t/selector-native-new"
& $py -IB "$src/test_selector.py"
& $py -IB "$src/prepare.py" $control $wave $out
if ($LASTEXITCODE) { throw 'unknown source graph' }
$options = '-T','cs_6_6','-E','main','-HV','2021','-Ges','-WX','-O3','-Qstrip_reflect','-I',$out
dxc.exe @options -Fo "$out/scalar.native.dxil" -Fc "$out/scalar.asm" "$src/native.hlsl"
if ($LASTEXITCODE) { throw 'scalar DXC' }
dxc.exe @options -D PAIRED=1 -Fo "$out/wave.native.dxil" -Fc "$out/wave.asm" "$src/native.hlsl"
if ($LASTEXITCODE) { throw 'wave DXC' }
& $py -IB "$src/prepare.py" $control $wave $out --seal $f
if ($LASTEXITCODE) { throw 'bad seal' }
cl.exe /nologo /W4 /WX /permissive- /std:c++20 /EHsc /O2 /utf-8 /Fo"$out/replay.obj" /Fe"$out/replay.exe" "$src/replay.cpp"
if ($LASTEXITCODE) { throw 'native build' }
& "$out/replay.exe" --cpu $f $out > "$out/cpu.log"
if ($LASTEXITCODE) { throw 'CPU fixture' }
& $py -IB "$src/report.py" $f $out "$out/cpu.log" --expect cpu
```

Use PowerShell 7.4+ native redirection or raw subprocess output. Preserve the exact ASCII LF byte stream, without a BOM, transformations or other text. All paths passed to the executable must be absolute. On the original reviewed build the six distinct kernels, marker and palette have seal `cc77a21aee319174a23487b39201d4a91d907164dd1868bded856fca3ac4e7b2`. Both the Python preparation and the runner enforce this identity. The original `selector-native-01` output duplicated the scalar program and is excluded. The reviewed `selector-native-02` executable SHA-256 was `be97a0da65864025d3b6c59fba4d7037e597d59a775fb43c9525d2565da73a45`. Its independently regenerated CPU log SHA-256 was `a3d18a04076f011052ab9ab3b108a6bd071f67736ca755b1784e08a28f8e343e`.

When a device check is warranted, use the frozen, signed Agility runtime with D3D12Core SHA-256 `70a6d47d335b4a15180544c01a35b84474522a369dc582d85fe057313a3aeaa0`. The process checks the actual loaded module. Run a separate correctness pass first.

```powershell
& "$out/replay.exe" --verify $f $out > "$out/verify.log"
if ($LASTEXITCODE) { throw 'correctness excluded' }
& $py -IB "$src/report.py" $f $out "$out/verify.log" --expect verify --out "$out/verify.json"
if ($LASTEXITCODE) { throw 'receipt excluded' }
```

Only after reviewing that receipt, in a separate coordinated measurement window with a quiet GPU, use its lowercase SHA-256 as `$pin`. Measurement repeats the full verification and requires byte equality to the earlier receipt before recording any timestamps.

```powershell
& "$out/replay.exe" --measure $f $out "$out/verify.log" $pin > "$out/measure.log"
if ($LASTEXITCODE) { throw 'timings excluded' }
& $py -IB "$src/report.py" $f $out "$out/measure.log" --expect measure --prior "$out/verify.log" --prior-sha256 $pin --out "$out/measure.json"
```

## Work and controls

* Each dispatch has 2,048 groups of 64 threads. Registers t0 and u0 are raw root descriptors in space 1. Each root points just past 64 guard words. The logical output and both guards are seeded before every dispatch. A per-slot readback checks every byte, including the seeded values of physically suppressed threads. Input and seed buffers are uploaded to immutable DEFAULT resources before trials and kept through all fences.
* Scalar profiles present all 32 keys, first uniform within each group and then varied across consecutive invocations. Paired uniform and divergent profiles exercise every pair of masked keys in both regions. Arbitrary high raw bits are present. The mixed case exercises each of the 1,024 key pairs under all 16 two-region enable masks, including skipped threads interleaved with active threads and an entire suppressed group. No assumption about how hardware assigns IDs to wave lanes is needed for correctness.
* A disabled logical lane in the second region retains both carried words. Its disabled key can be zero, 27, 31, 32, 0x80000000, UINT32_MAX or an arbitrary large value. Enabled keys 26, 27, 30 and 31 replace the auxiliary word, and only 27 contributes a nonzero replacement. The CPU oracle uses an explicit per-half switch. The native program uses independent range checks. The Python audit rebuilds all raw values, seeds and expected images independently.
* The mixed dispatch has 32,816 physically suppressed invocations. The remaining invocations contain 196,512 enabled and 196,512 disabled logical decisions, with 24,561 residual keys. Every intended output word must differ from the seed. The two correctness sweeps check ABCD then DCBA with exact CS invocation counts. A missing store, unguarded inactive write or stale receipt is a refusal.
* Timing rotates the starting profile on each of eight sweeps, using ABDC, BCAD, CDBA, DACB and the reverse order of those four blocks. Each label occupies every position twice and each ordered pair of distinct neighbors appears twice within the blocks. Each dispatch gets a full output check. Pipeline statistics are collected only in separate correctness sweeps, including postflight. All uploads, seed copies, resource transitions and readbacks lie outside the bind-and-dispatch brackets. Queue overlap with those adjacent operations may still affect timestamps.
* The report retains timestamp and QPC brackets, submission sequence, clock calibration and every per-block ratio. A/D measures repeatability. A/B measures the compiler change. B/C compares the optimized kernel to a separately compiled fixed LUT. CPU measures recording only. Unresolved CPU intervals suppress that profile's CPU ratios. Reversed, unresolved or clock-inconsistent GPU timings are excluded. No samples are trimmed.

The synthetic key populations are stress cases. No full workload or actual key frequency distribution is assumed. The comparison excludes upstream data production, material and texture work, other control flow, register pressure of the full shader and the surrounding device schedule. Even a consistent isolated advantage cannot establish a frame-time, full-program or game parity claim.
