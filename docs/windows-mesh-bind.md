# Direct raw views in mesh loops

The [selector](../crates/larp-shader/src/emit/bitcode/indexed_srvs/mesh_bind.rs) keeps repeated, uniform loads behind fixed, bounds-preserving raw SRV bindings. The current experiment requires dense user rows and adaptive indexing, a complete eligible projection, no pre-existing bundle and two to eight consecutive, distinct raw promotions starting at t0. Require at least two static loads per view in reachable natural loops and at least twelve across the group. Reject a group if the separate tables would cost more root words than adaptive indexing. These are candidate-selection heuristics. They do not estimate trip counts or hardware performance.

Keep LARP_MESH_BIND unset outside isolated trials. The singles arm leaves the original separate tables in place. The bundle arm uses one contiguous range and can require new visible slots and CPU publication. Neither arm changes the promotion budget used in root retries. The optimizer preserves the common address model only for this selected group, after verifying the surviving singleton SRV, register and space. The ordinary host still resolves slots, applies shape or null policy, retains resources, sets bias fields by register and keeps raw bounds checks. The linked driver must accept the selected plan without a fallback. Additional slot pressure, CPU setter costs, command types and allocation failure behavior must be evaluated before any deployment. The singles arm avoids the extra run allocation.

## Reproduce the static comparison

In an isolated SDK shell, use a fresh absolute directory and a private trusted archive. Set LARP_TEST_SHADER_RECORDS to the original created-shaders.bin file. Use the first nine render04 B compiler settings only. Explicitly leave LARP_DRAW_RECORDS unset. Start each arm in a separate process.

~~~powershell
$env:LARP_TEST_GRAPHICS_PAIRS = '4d13d75c51c8ffca+0fb6c60a7fb33330,adc5c689b0552cc2+64ea0f3428db6a24,b7a81f5b96f4ca93+43e24028d4a1faef'
$env:LARP_INDEXED_SRVS = 'adaptive'
foreach ($key in 'DENSE_USER_DATA','MESH_FINAL_INDICES','MESH_SCHEDULE','MESH_EARLY_COUNTS','BOUNDED_STRIDE_LOADS','PACKED_RECORDS','TABLE_FORWARD','MESH_SHARED_PREFIX') {
    [Environment]::SetEnvironmentVariable("LARP_$key", '1', 'Process')
}
foreach ($arm in 'adaptive','singles','bundle') {
    $env:LARP_MESH_BIND = if ($arm -eq 'adaptive') { $null } else { $arm }
    $env:LARP_TEST_MESH_BIND_DIR = Join-Path $out $arm
    cargo test --locked -p larp-shader --lib --features host -- archived_mesh_bindings --ignored --nocapture --test-threads=1
    if ($LASTEXITCODE) { throw $arm }
}
python -IB scripts/translation_mesh_bind.py "$out/adaptive" "$out/singles" "$out/bundle"
~~~

Require exit zero, matched_load_shapes and driver_heap_limits. Use the [Agility test binary](windows-grade-eligibility.md) with LARP_TEST_PSO_CACHE pointing at the original pipelines directory and the corresponding arm's directory and switches. Run archived_graphics_driver with --ignored --nocapture --test-threads=1. Use separate writable data and cache destinations. The driver test requires the actual selected 4d13 translation's byte hash, three shift lanes, entries 40/43/60, root layout and physical targets to match. These tests validate pipeline creation. They do not execute a captured mesh command.

## Decision on 16 December 2026

The offline default heap omitted 46 heap clamps, two title clamps and changed 34 slot literals. Require the driver limits of 999,999 and 606,782. The first corrected build still split one two-lane read. Preserving the projected raw address model restored all 166 raw loads. The [audit](../scripts/translation_mesh_bind.py) of mesh-bind-archive-03 found 38 promoted loads, 33 in loops, 76 promoted DWORDs, identical offsets, shifts and bounds. Both fixed layouts emitted the same bytecode. All five companions retained their bytes. Three independent t3 loads moved over arithmetic. Estimated peak live SSA stayed at 131. The original 4d13 root cost of 17 DWORDs fell to 16 with singles and 14 with the range. All eight states in the three-pair selection passed in each arm, zero fallback.

The [separate device comparison](../scripts/native/mesh_bind/README.md) favors singles for further evaluation. It uses reconstructed loop data flow and synthetic operands. Verify real resource ownership, upload and command cost, indirect commands, full geometry and pixel outputs, stability and repeated controlled gameplay before considering production use. No native performance conclusion follows from either study.
