# Projecting repeated mesh descriptor reads into root constants

A raw t252 table load can lie between a uniform root index and several dependent resource accesses. The host already has the final table contents. Project repeated fixed entries directly into a small mesh b0 suffix. The shader consumes exactly the same DWORD, including nulls and shift tags. The list still supplies every other read. The experiment leaves the baseline ABI valid and only changes the root width where two compatible PSOs can be made.

## Boundaries

* Isolated native Windows replay builds without diagnostics. Leave `LARP_MESH_TABLES` unset for baseline. A comma-separated list of 16-digit shader hashes enables only those inputs. `1` admits all candidates subject to the same proofs. The switch affects pipeline cache identity. Keep each variant's cache separate.
* The shader compiler's explicit [sibling request](../crates/larp-shader/src/emit/table_sibling.rs) never publishes its alternate as the ordinary translation. Accept only meshed, physically dense, indexed input with one known table binding, verified row/lane addressing and exact byte offsets. The [rewrite](../crates/larp-shader/src/emit/bitcode/opt/table_projection.rs) declines mixed addressing, limits the suffix to six words, scores repeated reads and tests static liveness at the peak and tails. Each replacement is at its original consumption site. Keep the dynamic zero dependency and all other effects.
* The [host](../crates/larp-gpu/src/pipeline/host/table_sibling.rs) requires exact translated source, code and metadata under the original compiler settings. No substitutions, lean retries, quad variants or prior component links. Bound positive and negative results to 2,048 keys and 16 MiB of projected code and entries, with cache reclamation. Only b0 of the mesh stage may grow. Check its visibility, register, space, width, stage limit and the complete 64-DWORD signature limit. Cache the two PSOs separately and keep the ordinary one as the sole warm manifest entry. On real failure retry the original narrow path. A warm-only manifest skip remains a skip.
* A direct mesh command can defer the pipeline choice until normal list resolution and convergence. Check explicit view creation success, owner, heap, list, live generation, slot order, disjoint aligned ranges, exact encoded b0 offset and word bounds. Publish the [complete suffix](../crates/larp-gpu/src/pipeline/mesh_prune/table_words.rs) only when all required words are known. Never read WC mappings. Cached own ranges without a matching mirror, missing inputs, unconfirmed scratch views and indirect commands retain ordinary code. Preserve root argument tracking and hold the selected PSO through submission.
* The report counts candidates, ready pairs, ordinary binds at the direct selection point and projected binds. These counters do not measure completed draws. Preserve a separate accounting of draws, misses and failed submissions.

## Offline receipts on 16 December

The ignored `archived_table_siblings` test in `larp-shader` uses the same trusted recorded sources and selected pairs as [mesh columns](windows-mesh-columns.md), with a fresh absolute `LARP_TEST_TABLE_DIR`. The [independent checker](../scripts/translation_mesh_projection.py) reads the unmodified outputs, a separate baseline and the actual attempts. Compare with the same compile switches including indexed SRVs and dense user data.

| Mesh | Baseline b0 → shared b0 in DWORDs | Static t252 reads | Static instructions | Peak liveness estimate |
|---|---:|---:|---:|---:|
| 4d13 | 12 → 16 | 40 → 19 | 4,606 → 4,581 | 131 → 130 |
| adc5 | 8 → 16 | 45 → 19 | 8,538 → 8,499 | 159 → 159 |
| b7a8 | 8 unchanged | Declined | Unchanged | Unchanged |

The actual archive retained 19 ordinary graphics states and created two extra PSOs for the exact projected pairs. See `tests/archived-driver-tables01/B.log`. The separate device fixture intentionally constructs a post-optimization input for the projector. Use `LARP_SHADER_OPT=0` only for these two isolated fixture processes. Run from a matching SDK environment.

~~~powershell
cargo test --locked -p larp-shader --features host --lib -- table_words_device_preflight --ignored --nocapture --test-threads=1
cargo test --locked -p larp-shader --features host --lib -- table_words_device_readback --ignored --nocapture --test-threads=1
~~~

All four synthetic programs validated after declaring the test output UAV correctly. The RTX 5070 Ti returned all 147,456 expected words over 36 dispatches, including deliberately incorrect suffix values on 12 controls. This checks the transformed word path. Real geometry, downstream dynamic accesses and gameplay equivalence still need separate validation. Static counts and driver acceptance do not establish a GPU speedup.
