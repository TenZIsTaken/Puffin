# Packed record access in mesh shaders

## Decision on 16 December 2026

Start with four packed-index loops in the 4d13 mesh stage. Proving the index range could simplify byte extraction and combine adjacent raw reads without changing the interface. **Only static sites are counted. No speed or dynamic load count is known.**

## Evidence

The 4d13 + 0fb6 pair appeared in 3,175 reported [stats01](windows-shader-work.md) frames on build `c5a200bb2360-20261215213957`. The separate pixel-program aggregation includes 5,360,000 mesh invocations in 875 samples. It cannot identify loop activity.

The [archive reader](../scripts/translation_wave_work.py) matched creation records to key-verified VSH5 entries. I examined the ordinary `shader.dxil` variants in memory with the Windows 10.0.26100.0 SDK disassembler. The model groups up to four consecutive DWORDs of one type, handle, block and record base. It permits no gaps and keeps reads separated by wave operations apart.

| Stage | Total raw reads | Subset | Scalar sites in subset | Grouped sites, model only |
| --- | ---: | --- | ---: | ---: |
| 4d13 MS | 204 | Four packed-index loops, two 60-byte streams | 60 | 26 |
| adc5 MS | 394 | Four direct-counter loops, 60-byte records | 56 | 16 before limits on motion |
| 64ea PS | 39 | One indirect 84-byte stream | 20 | 6 on a separately guarded path |

Each 4d13 stream has two loops. The first has 4, 6, 1, 6 and 1 reads per block, grouped into 2, 2, 1, 2 and 1. The second has 1 and 11 reads, grouped into 1 and 4. The existing [stride proof](../crates/larp-shader/src/emit/bitcode/opt/stride.rs) requires a self-edge and direct counter. Its [adc5 result](windows-frame-timing.md#bounded-mesh-shader-loads) was 56 → 20. Reaching 16 may cross a texture sample and extend live ranges. Exclude 64ea because the iteration cap cannot bound an index loaded from memory. A future fast path needs a whole-span overflow and clamp check, scalar fallback, and reconvergence before helper-lane and wave reads.

## Proof obligations for 4d13

1. Require a natural loop with one entry and one latch. Watchdog and data counters enter at zero together and increment by one on every back edge. The latch forces exit when the next watchdog reaches 256. Each current index `i` is in 0..255. Preserve all other exits. Reject ambiguous dominance or changed counter, guard or edge polarity.
2. The signed division correction vanishes. Subtracting the masked multiple of four leaves the low two bits. The byte shift is 0, 8, 16 or 24 and cannot affect either width extraction. Both widths equal 8. The record number is exactly `(packed_word >> shift) & 255`. The source word address is bounded by `65535 × 912 + 64 + 252 + 12 = 59,768,248`.
3. The largest record DWORD starts at `255 × 60 + 56 + 12 = 15,368`, including bias. Neither unsigned wrap nor the 0x7fff_ffc0 clamp can occur. Recognize the original guard and the equivalent `share_view_shift_bounds` form in the [optimizer](../crates/larp-shader/src/emit/bitcode/opt.rs). Descriptor length remains an independent constraint.
4. Preserve extraction bits, bias, 4-byte alignment, per-component bounds and null behavior. Require read-only raw SRVs, identical handles and shifts, dominating inputs and ordinary component extracts. Reject status uses, intervening writes, barriers, convergence operations and worse pressure estimates. Exercise truncated tails, all biases, all index bytes, exit boundaries, divergence and inactive lanes. Bounded indices imply nothing about wave participation.

## Implemented compiler experiment

`LARP_PACKED_RECORDS=1` selects the [mesh pass](../crates/larp-shader/src/emit/bitcode/opt/packed.rs). The setting is part of the translation key. It only runs with folding, dead instruction elimination and wide loads. Derive the inclusive counter maximum from a unit-step latch and the matching watchdog. For a nonnegative counter, subtracting a masked copy is equivalent to retaining the complementary bits within the proven range. A width can become constant only if the variable low part cannot reach the field. Ordinary integer simplifications propagate to dependent expressions. The final widening round in changed modules requires contiguous fields and fences off wave, side-effect and unknown operations. The existing direct-stride switch is independent.

Use a trusted private history. Set `LARP_TEST_SHADER_RECORDS` to created-shaders.bin, `LARP_TEST_GRAPHICS_PAIRS` to comma-separated first+pixel identifiers from the five stats01 pairs and `LARP_TEST_PACKED_DIR` to a fresh absolute directory. Run `cargo test --locked -p larp-shader --features host --lib -- archived_packed_records --ignored --nocapture --test-threads=1` with the SDK validator. Repeat in a separate process with the five render01 settings and a new directory. Run [the independent SDK auditor](../scripts/translation_packed_audit.py) on those two directories using the same SDK dxc on PATH. It expands masks, checks each field in its block, base, shift and handle domain, and compares remaining instructions with normalized value IDs. It is specific to this recorded pair.

| 4d13 | Raw load calls | Record field DWORDs | SSA results | Estimated peak live values |
| --- | ---: | ---: | ---: | ---: |
| Ordinary, packed-04 | 204 → 170 | 60 → 60 | 4,592 → 4,374 | 144 → 144 |
| Five other settings, packed-05 | 203 → 169 | 60 → 60 | 4,594 → 4,376 | 131 → 131 |

The earlier general merge changed an unrelated floating multiply-add in block 136. The auditor rejected both initial arms. The corrected integer propagation preserved the normalized residual including operands and control flow. All ten fresh modules in each pairing passed SDK validation. The [offscreen independent comparison](../scripts/native/packed/README.md) covers the compiler transformation on synthetic inputs with compute dispatch. Actual draw results, physical registers, memory transactions, frame costs and native parity remain open.

## Separate lookup opportunity

Key t252 loads by source row and component, displacement and mask within one bound table. In 4d13, 43 sites have 19 keys and 12 exact repeats with a dominating prior load. In adc5 the counts are 51, 19 and 17. Five single-word entries cover 27 sites in each. All 56 heap-handle creations in 4d13 already mark indices uniform, including eight samplers. Avoid unconditional broadcasts. If latency warrants, deliver frequent [placed words](../crates/larp-gpu/src/draw.rs) through spare dense constants. Preserve inline tags, shifts, nulls, root budgets and placement fallback. Measure pressure and setter traffic separately from [indexed SRVs](windows-indexed-srvs.md).

## Independently optimized native reference

Derive the four loops' semantics from the original guest program and the captured resource contracts. Have a separate implementation use native HLSL with direct SRV bindings, unsigned byte selection, block-local vector loads, native loop bounds and the same arithmetic, sampling and output order. Compare against an independently tuned variant that reuses one packed DWORD across up to four iterations when all of those reads address immutable data. Preserve partial tails and early exits. Use a structured view only where its stride, offsets, bounds and aliasing are equivalent. Count any repacking, staging, synchronization and additional storage. Choose the faster correct reference on development inputs before measuring held-out draws.

The archive lacks execution-time inputs. A genuine comparison requires the same dispatch arguments, active-lane and per-group inputs, complete bound buffer ranges, descriptors, shifts, textures, samplers and original pipeline state. First reproduce the original outputs. For an isolated loop reference capture every live-in, compare every live-out, and describe the result only as loop cost. For a draw reference implement the rest of the mesh stage independently, keep the pixel stage and rasterization fixed, and verify indices, geometry, coverage, depth, color and motion on held-out inputs. A shared pixel program limits attribution to mesh work. The existing [synthetic mesh check](windows-mesh-indices.md) cannot supply these inputs. At the next coordinated batch compare repeated GPU timestamps, dynamic loads, stalls, registers, spills and occupancy on identical inputs. Keep gameplay and native parity decisions separate.
