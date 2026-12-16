# Queued Windows presentation diagnostics

The unscored historical warm-up stopped during presentation on 16 December. A stack trace through presentation and a first-chance exception inside the driver do not identify a cause. Keep HistWarmA and its modified cache excluded. No diagnostic run can replace a control in that comparison.

## What the probes change

In a Windows replay build without diagnostics, leave `LARP_PRESENT_SOURCES` unset for normal operation.

* `1` holds the physical scene and HUD owners on the queued copy recording. The submission declares reads and any recorded texture transitions against those owners. The HUD uses a separate shader-visible page with 64 slots. A reservation survives through the recording's next reset. An overflow goes to a page private to the same recording.
* `ordered` also takes the host submission mutex immediately before reading the scene layout. Title layout publication already uses it. The copy hands that guard to the existing submit path, which releases it before the swap chain call. Holding the lock across recording may itself change contention. Never use this diagnostic to measure throughput.

Both modes apply only to plain queued copies. Synchronous readbacks, generated frames, an enhanced scene, warp and scene filtering are outside the comparison. The presence of a switch does not prove its coverage. Each guarded call logs its title frame, flight, earlier outstanding presentation count, number of HUD planes and whether the earlier lock was actually held. Its return log carries the exact HRESULT before any later bookkeeping. A flight still tracked by the host may already have completed on the device. The number of earlier presentations is not the number of occupied descriptors.

A refusal, missing call, unexpected result, omitted work or image mismatch invalidates the diagnostic. A clean run with a guard cannot establish that a prior failure was caused by that condition. Record configuration, build and cache identities, process exit, focus, input, visual coverage and the run's complete workload separately. Keep settings, isolated data and the 4K display unchanged.

## Read a predeclared diagnostic window

Set the input values from the frozen launcher receipt and marker contract. Supply the entire original launcher log. The interval is inclusive. Do not shorten it after inspecting the log. Run separately from the frozen historical verifier.

```powershell
python -IB scripts/translation_present.py "$log" --sha256 "$digest" --mode ordered --first $start --last $end
if ($LASTEXITCODE -ne 0) { throw 'Incomplete guard evidence' }
python -IB scripts/tests/test_translation_present.py
```

The [reader](../scripts/translation_present.py) rejects missing announcements, sequence gaps within the requested interval, unanswered calls even after the interval, failing HRESULTs, an existing invalid marker, first-chance exceptions and failed leases. It only evaluates presentation logs. It cannot certify visual correctness, stability, a clean exit or native performance.

## Offscreen device checks

Use a configured x64 build shell and a clean child environment per command. Use the pinned project tooling and a private Cargo target directory. Each test owns global device state and requires its own process. No title, swap chain, host desktop input or timing is involved.

```powershell
$env:LARP_PRESENT_SOURCES = '1'
cargo test --locked -p larp-gpu --features replay --lib -- planes::retained::device::queued_hud_leases_survive_wrap_and_recycle --exact --ignored --test-threads=1 --nocapture
```

The [HUD test](../crates/larp-gpu/src/planes/retained/device.rs) prepares 196 opaque source colors, each displayed on a 4 × 2 RGBA8 target. It closes two lists before submission, executes only the first, verifies that its descriptors remain held through completion, recycles 33 slots on reset, and runs the replacement before the still-pending list. It checks every tight pixel for all three recordings. The probe exercises the actual blend PSO, heap, draw and recording holds. It does not exercise title ownership resolution, HDR, transparent HUD content or DXGI.

In a separate shell for the [tiled heap experiment](../scripts/native/heap-copy/tiled/README.md), use an NVIDIA D3D12 device.

```powershell
$env:LARP_HEAP_SCATTER = 'tiled'
cargo test --locked -p larp-gpu --features replay --lib -- host::tiled_publication_test::ninth_packet_flushes_graphics_before_copy_then_recycles --exact --ignored --test-threads=1 --nocapture
```

The [queue test](../crates/larp-gpu/src/host/tiled_publication_test.rs) preloads the entire destination on COPY. Eight distinct tiled packets wait in one graphics prelude. A ninth eligible packet must use COPY, overwrite the first stripe, and preserve all other sparse and bulk writes. The test checks both fence stamps, the copy count, all 262,656 bytes, retirement and a second complete epoch on the same eight slots. It excludes active game work and typed aliases.
