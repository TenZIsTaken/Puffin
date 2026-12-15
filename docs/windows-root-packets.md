# Replacing graphics setter calls with indirect drawing

## Decision and evidence

Prototype a narrow graphics path that retains the current shaders and collects changing root values into an indirect argument buffer. Measure how often descriptor tables stay stable across adjacent draws before committing to that path. A separate shader variant can address changing table handles if measurements justify its added risks.

C02 observed roughly 149,661 resolved attempts and 89,273 D3D12 root setters per frame across graphics and compute, after the `Sent` cache suppressed about 40%. Roughly 37,285 calls programmed tables, 34,686 programmed views and 17,302 programmed constant blocks. The [graphics root replay note](graphics-root-replay.md) explains the sampling limits. Neither these counts nor the 1.43 ms of unsent intervals overlapping deferred translation provide a setter time or a distribution of compatible graphics runs.

Existing [root cache compaction](windows-translation.md) kept all calls that change an argument. [Deferred setter plans](windows-command-plans.md) and the PSO binding program work before those calls. Puffin already shares system SRVs used by both stages and supports promoted SRV bundles. The packet path addresses the remaining host calls. Its CPU model is standalone. No game or driver behavior changes.

## Two layouts

* **Current shader interface.** Consecutive resolved draws can share a command signature while their list, pipeline, root signature, heaps and generations, input assembler, targets and raster state stay fixed. Keep unchanged roots, including all descriptor tables, on the list. Encode each changing root as a complete constant block or an aligned CBV or raw SRV address, then the draw or indexed draw. Emit a single `ExecuteIndirect` with an exact command count. A changing descriptor table breaks the run because it is absent from the [indirect argument types](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_indirect_argument_type).
* **Experimental shader interface.** Replace only an explicitly eligible single promoted SRV table with its heap index appended to that stage's sole existing root constant block. This consumes the same root DWORD budget. Keep all other tables fixed. This variant needs matching translated shader bytecode, root layout and PSO, all keyed separately in the cache. `pipeline/host.rs::root_flags` already requests direct heap indexing. The shader emitter must preserve view type, signedness, null behavior, shifts, sampler semantics and any nonuniform index marking. Directly indexed resources have volatile descriptor and data semantics, which can lose optimizations of the current table path. See the [SM 6.6 dynamic resources specification](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_DynamicResources.html).

The [D3D12 indirect drawing rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/indirect-drawing) require tightly packed fields, alignment of addresses, a matching root signature when setting roots, and reset of modified bindings after execution. The model explicitly restores every changed root of the original interface. After the experimental signature it restores the original PSO and signature plus all original roots. This preserves the state assumed by later `Sent` calls. The model charges both direction changes for the alternate PSO and signature. The ordinary plan charges all inherited root setters, one indirect execution and each restoration. The direct call floor counts the draws and changed roots after the first draw, assuming the first inherits all roots for free.

## Offline proof

Run from the checkout with Python 3.

```powershell
python -B scripts/translation_root_packets.py
python -B -m unittest discover -s scripts/tests -p test_translation_root_packets.py -v
```

Six focused tests passed on 2026-12-15. They include 256 seeded streams evaluated under both policies, mutation of every row, signed base vertices, odd constant sizes, address alignment, stale heap generations, changed state, external events, unsupported arguments, the 64-DWORD root limit, missing restores and upload budget exhaustion. The interpreter reconstructs each draw and each logical root value directly from the encoded packet, compares every checkpoint to the original stream, and checks the state after the reset and restore.

| Synthetic 32 indexed draws | Policy | Packed draws | Argument bytes | Calls in packed work | Direct floor for that work |
| --- | --- | ---: | ---: | ---: | ---: |
| Stable SRV table | Original ABI | 32 | 1,536 | 6 | 125 |
| Stable SRV table | Indexed table ABI | 32 | 1,664 | 11 | 125 |
| Changing SRV table | Original ABI | 0 | 0 | All direct | All direct |
| Changing SRV table | Indexed table ABI | 32 | 1,664 | 11 | 156 |

Counts model API calls only. They omit signature construction, CPU data preparation, waits, residency, memory traffic and driver or GPU processing. The 64-draw and 1 MiB defaults bound this proof. Neither is a hardware limit. The synthetic results cannot predict workload coverage or throughput.

## Integration gates

1. Capture actual resolved graphics draw boundaries and arguments, PSO and root generations, typed table eligibility, heap and descriptor generations, fixed input and output state, intervening operations and resource pins. `.vkt` lacks resolved arguments. `.vkb` tokenizes addresses and excludes duplicate setters, including some shared-system-SRV cases. It lacks draws, actual table classes and intervening hazards. The first hardware checkpoint smoke failed and the revised fixture still needs verification. Use these recordings only within their documented scope.
2. Eligibility must be proven before deferring a direct draw. Run all normal resolution, resource tracking and descriptor ownership checks. Keep immutable state and resource references live through GPU retirement. Split at alias changes, writes or barriers, unsupported views, queries, predication, instrumentation boundaries, external access, cuts, reset, abandonment and close. Never defer a draw past GPU work emitted by preparing its successor. Keep the direct fallback until every command and allocation is valid.
3. `draw.rs::host_signature_made` currently keys only by kind and stride and supplies no root signature. A separate cache must own the actual root signature and the ordered argument descriptors, including indices and widths. Enforce the [ExecuteIndirect buffer, state and list constraints](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-executeindirect) and retain the upload slice until its fence completes.
4. Measure eligible run lengths and host calls saved **after** restores against argument bytes and CPU packing cost. Validate GPU checkpoint output including subsequent ordinary draws, target images, ordering and queue gaps. Compare the shader-changing policy separately. A low stable-table hit rate is a reason to investigate the second interface. No policy should be promoted from these CPU counts alone.
