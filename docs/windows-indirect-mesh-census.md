# Indirect mesh signature census

The excluded Discovery06 diagnostic reported 43,374,947 thin `EXECUTE_INDIRECT` opcodes over its complete windows. That counter says nothing about the fraction that executed dispatches, mesh dispatches, draws or no host command. The [direct mesh analysis](../scripts/translation_mesh_runs.py) found 461 eligible direct rows, all singletons, among 5,925,530 direct mesh calls. These facts motivate a separate question about actual host signatures. They provide no scored gameplay evidence.

## Activation and boundary

Use the existing native Windows `replay` build without `diagnostics`, with `LARP_MESH_BATCH_CENSUS=1` and the approved `LARP_MESH_BATCH` pairs. Neither root recording nor packet capture can be requested. No new environment, shader, alternate PSO, dispatch or cache identity is introduced. The ordinary build has no hook. The replay path tests the existing armed flag before collecting any command information. Keep the active diagnostic out of performance comparisons.

The [thin observer](../crates/larp-gpu/src/list/thin/mesh_steps.rs) still closes every direct run on an indirect opcode. It additionally scopes one thread-local observation to that opcode. [State::execute_indirect](../crates/larp-gpu/src/draw.rs) declares the candidate beside `indirect_mesh_bind`, after the real cached signature was chosen. A second check runs only after the physical calls, including the entire split loop. The [observer](../crates/larp-gpu/src/draw/mesh_runs/indirect.rs) requires the cached signature object and kind/stride to remain identical. The signature constructor has one argument descriptor and no root arguments.

Only a matching dispatch-mesh signature of stride 12 with maximum one, no count, conversion, scratch, split or offset change, and exactly one aligned validated 12-byte range can reach the single-record classification. The ordinary binder must independently report `MeshBind::SingleIndirect`. No argument or counter contents are inspected. GPU group dimensions and even zero-work records remain unknown.

For that narrow class, collect root attempts only for requested mesh/pixel pairs that have a batch sibling. Verify the bound ordinary PSO and root, complete setter receipt, actual sent values, target and query state, stable list/part, generations, resources and one indirect-epoch advance using the existing direct observer. Refuse any extra preparation command. A distinct previous-row slot can survive only CPU-only setters and pipeline selection within the same thin chunk. All other cuts, direct calls, failed and abandoned observations break adjacency. Numerical resource and signature identity, offsets and root contents stay local to the translating thread. The aggregate contains no pointer, argument address or root words.

## Receipt interpretation

Every 120 ticks the existing completed-chunk accumulator reports separately under `larp_gpu::draw::indirect_census`. The direct target and records remain unchanged. A window can include startup or cross presentation boundaries. An incomplete final window is absent.

| Field | Meaning in array order |
|---|---|
| `steps`, `status` | Thin indirect opcodes. Abandoned, invalid/nested, no physical declaration, declared without completed issue, completed |
| `original` | Original kinds among completed steps. Draw, indexed draw, dispatch, mesh, unknown |
| `issued` | ExecuteIndirect calls by actual host signature in the same order. A split dispatch contributes four physical calls. No GPU payload multiplier |
| `treatment` | Host mesh classification, first matching exclusion wins. Index zero is the admitted single shape. Further indices are rewritten/kind mismatch, counted, non-unit maximum, padded stride, range/alignment mismatch and binder disagreement |
| `caps` | Original maximum zero, one and many. Each has uncounted then counted |
| `stride` | Host mesh stride 12, 16, other |
| `mesh`, `single`, `siblings` | Physical mesh calls, single-shape subset and independent count with a requested batch sibling |
| `rows`, `attempts`, `setters` | Single-shape commands with complete receipts and their ordinary root attempts and actual setter calls |
| `refused`, `gaps` | Single-shape refusals and cuts between admitted neighbors, indexed by [Cut](../crates/larp-gpu/src/draw/mesh_runs/plan.rs) |
| `starts` | Admitted rows without an immediately available admitted previous row |
| `adjacency` | Identical MS constants first, then changed MS constants. Within each half, same buffer immediately following at +12, same range, other offset on same buffer, different buffer |
| `profiles` | Number of following pair records without and with siblings. Each category keeps at most 16 distinct pairs. A missing pixel stage uses 16 dashes. Malformed and overflow keys go to `unprofiled` and `unprofiled_rows` |

Require `sum(status) == steps == indirect_ops` from the matching direct window. Require `sum(original) == status[4]`, `issued[3] == mesh == sum(treatment) == sum(caps) == sum(stride)`, `single == treatment[0] == rows + sum(refused)` and `rows == starts + sum(gaps) + sum(adjacency)`. Pair records are grouped by requested shader hashes and sibling presence. Require the declared number in each category, no duplicate keys within a category and matching aggregate calls and rows after adding the explicit unprofiled counts. Overflow means individual pair counts can be incomplete. Do not use a missing pair as evidence of no use in that case.

Bucket zero of `adjacency` is a narrow upper bound on opportunities to combine adjacent records using one unchanged signature. Bucket four would additionally require a new per-record root delivery mechanism. Neither establishes stable argument ownership, intervening GPU writes, hazards under altered submission, legal merged bounds, equal group extents or equivalent raster order. Do not feed these rows to the direct packet estimator. If most activity is elsewhere, use the signature and refusal breakdown before designing a grouped path.

For the next coordinated CPU suite, filter the existing library test invocation to `draw::mesh_runs` with the replay feature. The five new tests cover signature and range mutations, all eight relation buckets, cuts and physical-versus-logical counts, abandonment/nesting, and bounded pair accounting. No device is required.
