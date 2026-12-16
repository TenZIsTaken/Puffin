# Sharing the first mesh calculations

The [late compiler experiment](../crates/larp-shader/src/emit/bitcode/opt/mesh_shared_prefix.rs) is off by default. With `LARP_MESH_SHARED_PREFIX=1` on native Windows NVIDIA hardware reporting a maximum wave of 32, eligible 128 × 1 × 1 mesh groups compute selected uniform scalars once. The hypothesis is that fewer waves issuing those reads could outweigh the added dependency on thread zero. The extra barrier, inactive lanes, address operations and shared memory could also make it slower.

## Safety boundary

Run after optimization with dead code removed. Accept only a straight-line entry with one physical flat ID, no incoming edge and one conditional exit. Group IDs, b0 words and enabled components of immutable, uniformly addressed raw SRV reads can feed the leader through a restricted set of defined integer operations and bitcasts. Keep b0 reads and escaping handles with their full operand chains. Refuse unsupported operations, varying addresses, status uses, preexisting shared storage, writes other than mesh outputs and programs without exactly one count instruction.

The original flat ID and group size stay intact. Only flat ID zero takes the leader path. It writes one fixed TGSM slot per shared scalar. Every invocation reaches one group synchronization and TGSM fence before any original branch. Float values cross as bits and predicates as zero-extended words. All invocations then run their original lane arithmetic. Branches, phi incoming edges, wave operations and mesh outputs consume the corresponding scalars. The pass requires at least 48 leader definitions and four eligible raw read sites, one to eight transfer words and a conservative changed-region liveness bound within the old estimate. A refusal leaves the optimized module untouched. The switch participates in the compiler key, with a separate [non-native cache domain](../crates/larp-gpu/src/shader_cache.rs).

## Archived comparison on 16 December 2026

The [stats01 study](windows-shader-work.md) identifies the three mesh sources. These are new translations of those recorded inputs. Both variants of each stage passed SDK validation. Five [compiler checks](../crates/larp-shader/src/emit/bitcode/opt/mesh_shared_prefix/tests.rs) passed in `tests/shared-leader-01.log`. The initial archive command hit an existing output directory. The fresh directories below retain the successful results. The [independent parser](../scripts/translation_mesh_prefix_audit.py) initially rejected a plain arithmetic right shift in the base 4d13 suffix. Allowing that operation still requires identical operands and instruction order. Six [synthetic mutation tests](../scripts/tests/test_translation_mesh_prefix_audit.py) passed.

| Mesh | Entry definitions kept on all threads | Leader definitions | Leader raw reads | Lane operations after sync | TGSM bytes | Independent before and after peak |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 4d13 | 30 | 60 | 6 | 4 | 24 | 131 |
| adc5 | 53 | 55 | 5 | 4 | 20 | 159 |
| b7a8 | 21 | 63 | 5 | 4 | 32 | 72 |

Both base and packed arms agree in this table. The table describes the final emitted shaders. One intermediate b7a8 attempt reported seven words before the selected eight-word form. Each candidate adds two blocks. The auditor derives the uniform slice from the control, checks every definition through the split, both bit conversions, fixed slots, exact mode 9 barrier and order, and matches all remaining SSA operands, phi edges and branches. The SDK declarations differ by the TGSM global and barrier declarations. Binary interface parts agree after accounting for the PSV shared-byte count. Live SSA includes extracted tuple fields and excludes handles. All loop-tail counts agree. These are static sites and estimates. Neither the driver instruction schedule nor actual register allocation, image fidelity or execution speed has been measured.

## Reproduction

Use the isolated Windows SDK shell, trusted private shader records and fresh directories. Set `LARP_TEST_SHADER_RECORDS` and `LARP_TEST_GRAPHICS_PAIRS` as in the [mesh study](windows-mesh-indices.md), selecting 4d13, adc5 and b7a8 with their original pixel pairs. Use the render02 B switches for dense user data, adaptive indexed SRVs, final indices, scheduling, early counts and bounded stride loads. Enable `LARP_TABLE_FORWARD=1` in both processes. The ignored test overrides packed records internally to produce both forms.

~~~powershell
$lab = "$HOME\PuffinLab"
cargo test --locked -p larp-shader --features host --lib -- mesh_shared_prefix
# In two fresh processes, set LARP_TEST_PACKED_DIR to separate new paths.
# Leave sharing unset for control and use LARP_MESH_SHARED_PREFIX=1 for trial.
cargo test --locked -p larp-shader --features host --lib -- archived_packed_records --ignored --nocapture --test-threads=1
& "$lab\venv\Scripts\python.exe" -B scripts/tests/test_translation_mesh_prefix_audit.py
& "$lab\venv\Scripts\python.exe" -B scripts/translation_mesh_prefix_audit.py "$lab\tests\mesh-sharedcontrol01" "$lab\tests\mesh-sharedtrial01"
~~~

The two private translation logs share their directory names with `.log` appended. The audit receipt is `tests/mesh-prefix-audit01.json`, SHA-256 `2d86d3ea8ca714262af8d9c664f233895ef1830890e5dff727c952266004635e`. Inputs and DXIL remain private. Creation history contains no gameplay resource contents. Require separate held-out draw capture and uninstrumented device timing before considering promotion.

## CPU export differential

The [bounded interpreter](../scripts/translation_mesh_exports.py) accepts the exact pair of SDK-validated b7a8 DXIL hashes in the private archive. It checks the separate sharing proof before decoding the two SDK listings. The programs have 42 and 44 blocks and use forward edges only. The interpreter walks that order with one register file per lane. Only arriving lanes run each block, phis use the actual predecessor, and a first-lane call requires a common value within each active wave. Each shared word has a unique writer. All 128 lanes must arrive before any load.

Inputs are generated, never copied from gameplay. The fixture places two rows of user words at b0, a 512-byte table at t252, a 16 KiB raw vertex buffer at t3 and separate typed, raw and one-dimensional texture descriptors. Each access checks the view shape, byte alignment, mask and complete in-bounds span. The largest ends observed for t252 and t3 were 372 and 11,000 bytes respectively. The fixture covers two paths to the geometry header, four DWORD-aligned biases from 0 through 12 bytes, four group IDs and counts around the 32-lane boundaries. All eight shared words changed across the inputs. A truncated t3, an unbound heap entry and a wrong texture shape each failed closed for both arms.

Both programs produced identical ordered argument bits, masks and destinations for 51,198 records over 32 groups. These comprise 4,096 per-lane count calls, 45,300 vertex component stores and 1,802 index writes. Thirty groups took divergent paths. Direct CPU formulas separately verified the expected counts, all 1,812 clip-space positions and every triangle index. There were 1,798 nondegenerate in-view triangles and four intentionally degenerate ones. Ordinary memory requests matched per lane. The five shared-prefix reads were identical for each original thread and issued by thread zero alone in the model. These counts have no direct mapping to driver memory requests or time.

The comparison uses the same finite floating-point arithmetic on both sides. It rounds modeled operations to binary32, computes multiply-add through Python double arithmetic and uses the host math library for transcendentals. Physical fast math, denormal handling and wave scheduling can differ. This test exercises the actual emitted programs on controlled inputs. It cannot establish rasterization, device safety on arbitrary data, gameplay fidelity or an independent native performance baseline.

~~~powershell
& "$lab\venv\Scripts\python.exe" -B scripts/tests/test_translation_mesh_exports.py
& "$lab\venv\Scripts\python.exe" -B scripts/translation_mesh_exports.py "$lab\tests\mesh-sharedcontrol01" "$lab\tests\mesh-sharedtrial01"
~~~

Five [synthetic model checks](../scripts/tests/test_translation_mesh_exports.py) passed. Receipt `tests/mesh-exports01.json` has SHA-256 `5888174617e7ee4e47e5690846dc30552f101ad0fd4215997814f782e77acfb7`. A device check could keep both DXIL files unchanged and compare accumulated triangle coverage on a 256 × 256 offscreen target with an independent top-left rasterizer. These coordinates map to integer pixel boundaries. Require bounds-preserving descriptors, all data and state verified before dispatch and an isolated hardware window.
