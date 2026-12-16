# Reusing records inside a compute loop

A repeated load with a new instruction ID can still read the same bytes. The compiler sometimes rebuilds the address calculation close to each use to lower register pressure. The [new pass](../crates/larp-shader/src/emit/bitcode/opt/record_reuse.rs) compares these calculations without changing them. A second option computes a repeated dot product early, reducing the number of components carried to the consumers.

This is an opt-in experiment for native Windows NVIDIA wave32 and the archived 5cf00dc39042edaf compute program. Leave `LARP_RECORD_REUSE` unset for normal translation. Its value participates in the shader cache identity. The experiment is absent from render05.

## Proof obligations

* Match the complete raw SRV load, function, exact annotated handle, contiguous mask, alignment and address. Require byte addressing. Keep each use of a wave operation, a phi, a changing memory value or an unrecognized calculation tied to its original definition. Number only a small set of integer operations, extracts and constant buffer reads. Preserve operand order, clamp placement and wrapping behavior. No new loads, wider loads or pointer arithmetic.
* The earlier read must dominate the later read. Check the source suffix, destination prefix and every predecessor path up to the most recent source. A back edge into the destination requires checking its entire body, including effects after the destination read. Refuse writes, barriers, atomics and paths beyond the traversal bound. Bound the number of prior candidates per lookup. In loop mode require strictly greater natural loop depth at the consumer.
* The reduce arm recognizes two identical three-term dot products in separate branches. Each coefficient comes from an extract with a matching load proof. The other inputs must be the same SSA values. Compute one multiply followed by two explicit FMads, retaining all operand positions. Emit at the end of the last defining block only when it dominates both branches and all the inputs are available. Apply to at most three chains. The implementation can execute nine extra arithmetic operations on a path bypassing both consumers. Divergent loads and stores stay inside their original control flow.
* Dead code removal drops unused instructions. The [independent checker](../scripts/translation_record_reuse.py) verifies the archived containers, host interface, residual graph, affected paths and arithmetic. It verifies the full triple on this input. Eligibility for other programs needs a separate proof.

## Archived inventory, 16 December

Every candidate validated 208 forms from 137 sources. Each left the other 207 forms byte-identical to the [mixed binding control](windows-mixed-bindings.md). The five loop tails are 137, 145, 312, 377 and 381 in the independent decoder. The last three remained at 87, 67 and 64 across all arms.

| Setting | Raw reads | Static instructions removed | Estimated peak live values | First two loop tails |
| --- | ---: | ---: | ---: | --- |
| Unset | 138 | 0 | 149 | 87, 90 |
| loop | 137 | 3 | 149 | 90, 93 |
| all | 115 | 104 | 163 | 90, 94 |
| reduce | 128 | 64 | 149 | 87, 90 |

Prefer reduce for the next independent device check. It places one scalar result in block 177 and two in 181 and removes five reads from each of 197 and 203. Counts are static. The two consumer blocks can be mutually exclusive. Actual physical register allocation, occupancy, traffic and timing remain unknown. Do not dispatch the unmodified shader against invented descriptors. Its later paths have dynamic UAVs, shared memory and synchronization obligations beyond the selected slice.

Rebuild the inventory using the [observed configuration](windows-observed-layout.md), `LARP_HOT_TABLES=loops`, and one setting per fresh process. Retain the complete SDK transcript adjacent to each folder with a .log suffix. Verify using the private input directory.

~~~powershell
$o = "$HOME\PuffinLab\tests\observed-01"
foreach ($arm in 'loop','all','reduce') {
    & "$HOME\PuffinLab\venv\Scripts\python.exe" -IB scripts/translation_record_reuse.py $o "$o/reuse-$arm-01" --mode $arm
    if ($LASTEXITCODE) { throw "Rejected $arm" }
}
~~~

The [cooperative mask traversal](../scripts/native/mask_walk/README.md) measures a separate synthetic workload. Its reference distributes selected indices over the available wave lanes. It cannot certify the ordered floating-point work above or the original shader's memory side effects.

## Device check, 16 December

The [synthetic control and reduction](../crates/larp-shader/src/emit/bitcode/opt/record_reuse_gpu_tests.rs) passed the SDK validator. Both used 32-thread groups, 136-byte and 512-byte records, remap inputs and two consumers of an ordered matrix product. The independent CPU calculation uses exactly representable inputs and covers all 16 pairs of address biases, zero or short views, bypasses, mixed branch choices and an isolated final lane. An explicit test invocation selects the reduction directly. Use separate processes for the two tests.

~~~powershell
$env:LARP_SHADER_OPT = '512'
cargo test --locked -p larp-shader --lib --features host -- record_reuse_device_preflight --ignored --nocapture --test-threads=1
cargo test --locked -p larp-shader --lib --features host -- record_reuse_device_readback --ignored --nocapture --test-threads=1
~~~

On the RTX 5070 Ti the two synthetic programs had 19 and 9 static raw sites. The pass moved three complete reductions. All 328,960 expected words matched across 40 dispatches including the guard regions. Readback log SHA-256 16c0fa16e8104b95046f163bf337d31f3edeefd287230e86f1a419dedc7b9510. This is an untimed test. The full shader uses additional material conditions, floating-point operations and communication absent from the fixture.
