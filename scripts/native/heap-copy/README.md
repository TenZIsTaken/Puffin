# Sparse heap publication replay

This is an isolated Windows D3D12 experiment on recorded copy **geometry**. It tests whether replacing many small copies with a compute dispatch pays for the additional host work and queue handoffs. The Discovery06 diagnostic failed an unrelated grading gate and remains excluded. Its copy stream has a separate immutable seal and independent [copy planning audit](../../../docs/windows-copy-replay.md). No title data bytes, gameplay frame-time observations or GPU addresses are used here.

## Frozen inputs and rejection rules

`replay.cpp` reads the private PFCP0001 file into bounded storage once and checks the SHA-256 of the whole file, including the original BLAKE3 trailer. `archive.hpp` checks the stored BLAKE3 against the authenticated prior receipt. It does not independently compute BLAKE3. Reverify that digest separately with [translation_copy_reference.py](../../translation_copy_reference.py) when establishing provenance. An unsealed, truncated, edited or different trace is refused. Do not replace a digest to admit a new stream.

The parser checks all 64 consecutive relative frame numbers beginning at absolute 3444, all 1,569 lists, 1,748 ordered batches and 37,457 rows, dimensions and ranks, nonempty nonoverflowing ranges, pair limits and the disjoint source and destination rank sets. Total input is 3,714,590,352 bytes. Ranks are local to **one list**.

1. Exclude paired lists without splitting them. Require a single heap target, immutable staging sources, DWORD alignment and the 32-bit address limits of `host::heap_scatter_send`.
2. Compute disjoint chronological last writers before considering size. Merge only adjacent mappings to the same source with contiguous source and destination addresses. Every selected list takes the original span route. Earlier ordered and interleaved fast paths do not apply to this subset.
3. Require at least 64 **surviving** copies of at most 256 bytes per batch. Pin all 32 selected list ordinals in order. Between them they have 12,380 raw writes, 223,277,784 input bytes and 24,192 overwritten bytes. Original lengths, rank equality, exact logical source and destination offsets and all holes are preserved. The remaining lists never enter this experiment.
4. Independently paint interval labels from the original rows and from the commands of each arm. Every emitted interval must have the precise winning rank and affine offset. No destination overlap or extra, missing or redirected byte is permitted. Negative controls exercise the seal, parser, range checks, rank exclusions, omitted/duplicate copies and invalid scatter entries. The planner also checks a known nested overwrite.

## Device experiment

Each source is an independent immutable upload buffer with a deterministic DWORD pattern salted by seed, original list ordinal, source rank and offset. A 64 KiB guard precedes and follows each logical allocation. The 32 selected batches share one synthetic 178,242,048-byte DEFAULT destination plus two 64 KiB guards. This models successive publication to a heap with possible overlap across drains. Capture ranks cannot prove physical cross-list aliasing. No source is inferred to be shared across lists.

| Arm | Queue work per complete 32-list sweep | Copy bytes | Shader bytes | Scatter entries | Dispatches |
|---|---|---:|---:|---:|---:|
| A | 12,380 CopyBufferRegion calls on COPY | 223,253,592 | 0 | 0 | 0 |
| B | All writes on DIRECT via ordinary heap scatter | 0 | 223,253,592 | 24,580 | 87 |
| C | 2,668 large copies on COPY followed by sparse DIRECT work | 222,377,416 | 876,176 | 9,712 | 34 |
| D | The same large copies and sparse work on one DIRECT list per batch | 222,377,416 | 876,176 | 9,712 | 34 |

The scatter shader, FXC target, flags, root bindings and 16 KiB entry limit follow [host.rs](../../../crates/larp-gpu/src/host.rs). Groups follow first source encounter. Table uploads cost 16 bytes per entry. The reference copy path records the canonical spans directly. Large copies in D precede a transition from COPY_DEST to UAV. A and C publish each COPY list via signal and DIRECT wait. C also waits on each preceding DIRECT result before the next COPY list. Each scatter returns the destination to COMMON, issues the global aliasing barrier and signals graphics publication. COPY buffer promotion and decay occur at separate ExecuteCommandLists boundaries. There is no concurrent destination access by the queues.

The CPU image oracle applies the unmodified original rows in chronological order. The first device check deliberately omits one valid DWORD. The entire output must differ from the correct image at exactly that word, which must retain poison. Each arm then verifies the initial poison and every cumulative list result including all holes and both destination guards. A mismatch stops the run. Upload buffers, tables, command storage and target remain live through the terminal fence. A successful fixture verifies **this** committed-buffer ownership model, not resource safety for a live title.

## Running privately

From the repository root in a Windows x64 SDK shell set `$out` to a private build directory and `$trace` to the sealed Discovery06 `copies.vku` file. Neither belongs in the checkout. Preserve source and executable hashes, the complete combined log and the process exit status.

```powershell
cl /nologo /std:c++20 /O2 /EHsc /permissive- /W4 /WX "/Fo$out\replay.obj" "/Fe$out\replay.exe" scripts/native/heap-copy/replay.cpp /link d3d12.lib dxgi.lib d3dcompiler.lib bcrypt.lib
if ($LASTEXITCODE -ne 0) { throw 'Heap replay build failed' }
& "$out\replay.exe" --cpu "$trace" 20261216
if ($LASTEXITCODE -ne 0) { throw 'Heap replay CPU preflight failed' }
```

`--cpu` does not create a D3D12 device. It ends at `cpu=pass` with the fully guarded final image digest. The final argument is an unsigned decimal 32-bit seed. Use the same seed for the entire comparison.

When approved for an idle device, select **one** of `--gpu` for correctness only or `--time` for the full preflight plus a bounded timed screen. Do not run both just to warm up. The latter includes an untimed warm sweep per arm. Allow approximately 1.45 GB of allocated buffers plus CPU oracle images and driver overhead. The complete timed command also performs about 27.3 GB of guarded readback outside measurements.

```powershell
& "$out\replay.exe" --time "$trace" 20261216
if ($LASTEXITCODE -ne 0) { throw 'Heap replay refused' }
```

Require the unchanged CPU receipt, adapter and shader identities, negative check, four matching final preflight hashes, complete order and final `complete=1` before interpreting samples. Each row covers a fresh complete sweep. Warm order is ABCD. Measured rounds use ABDC, BCAD, CDBA and DACB. Each arm occupies each slot once and each ordered within-round predecessor occurs once. The output is checked after every sweep. Never drop a slow round.

* Divide `record_qpc` by `qpc_hz` for the host recording interval. It includes packet grouping and splitting, table publication, command allocator/list reset, recording and close. Sealed input parsing, the common last-writer plan, payload creation and image checks are outside timing.
* `submit_wait_qpc` includes Execute calls, all interqueue signals and waits, submission overhead, the terminal fence and host wakeup. For serialized end-to-end comparison sum the two QPC intervals **within each observation**.
* Divide `gpu_ticks` by `gpu_hz` for the DIRECT queue timestamp envelope. It starts before any selected work, gates COPY where applicable, and ends after all queue handoffs. It includes submission gaps and waiting. It is neither pure compute time nor an independent duration to add to QPC. The same graphics marker lists bracket every arm. There are no per-list CPU completions inside a timed sweep.

Use the four paired rounds to **reject** unpromising mechanisms. They cannot establish stable tails, sustained throughput or a promotion decision. The selected batches intentionally concentrate small writes. There is no concurrent title work, paired-list consolidation, mixed-class retirement, actual aliased texture access, copy overlap with rendering, system staging pressure, unique producer ownership or source-payload comparison to a captured title. A candidate would still need these obligations resolved before live integration.

## Independent receipt audit

`verify.py` is pinned to the private heap-copy-02 executable and CPU receipt with seed 20261216. It requires Python with NumPy and blake3. A new compilation needs its own reviewed provenance. The reader independently authenticates the full trace, reproduces selection from reverse-painted source maps, recomputes command counts, reconstructs the complete guarded image and derives the omitted DWORD and expected buffer allocation sizes. The byte image uses one 178,373,120-byte array plus bounded working storage. CPU checking never opens a device.

```powershell
& $python -IB scripts/native/heap-copy/test_verify.py
$inputs = @('--cpu', "$out\cpu.log", '--exe', "$out\replay.exe", '--trace', "$trace")
& $python -IB scripts/native/heap-copy/verify.py --mode cpu @inputs
& $python -IB scripts/native/heap-copy/verify.py "$log" --sha256 $logHash --mode time @inputs
```

Use the independently retained raw log SHA-256 in `$logHash`. Use `--mode gpu` for a correctness-only device receipt. Require a successful captured process exit separately. The reader checks exact record order and content, all preflight hashes and guards, counter resolution, clock enclosure, frozen adapter IDs and frequencies. `--shader-sha256 HEX` and `--luid HIGH LOW` additionally bind the compiled FXC code and adapter instance to previously recorded values. Without these optional pins their values are observations only. Sealed files alone cannot prove the launched process identity.

The JSON preserves warmups separately and reports all 16 measured observations. For each pair the signed percent is 100 × (variant/control − 1) within each round. Lower is better. Inspect all four values, the range, the median after omitting each round in turn, and a separate two-tick resolution sensitivity on the paired median. Matching by slot crosses rounds and is a check for ordering effects only. None of these descriptive summaries provides a confidence interval.
