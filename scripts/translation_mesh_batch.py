"""Compare trusted SDK-validated Puffin MS binaries, one file pair at a time.

python -IB scripts/translation_mesh_batch.py --pair BASE.dxil BATCH.dxil \
    [--pair ...] [--capacity {2,3,4}] [--out NEW.json]

Independently construct the complete expected operation stream, including
the static bootstrap. Keep every original operation, its position, SSA and
control edges. The extra row term is group Y times the original padded row
count. Only b0 changes size. The constant pool may renumber existing values.
Require the requested capacity (default 4) for every pair. The physical
stride always comes from the original shader, independent of capacity.

This checks the supplied binaries only. It assumes every draw supplies
USER_ZERO=0 and its entire original b0 record at that stride. The host must
establish 1..capacity equal-X draws with Z=1, coherent publication, unchanged PS
inputs and all other state, lifetime, ordering and side-effect safety. It
does not establish legality of a dispatch, GPU equivalence or performance.
"""
import argparse
from collections import Counter
from dataclasses import replace
from hashlib import sha256
import json
from pathlib import Path
import struct
import sys
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_hot_tables as hot
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import Op, require
import translation_mesh_projection as model
from translation_pixel_projection import ANNOTATE, BIND, CB, Trace, num

GROUP = "dx.op.groupId.i32"
CAPACITY = 4
CAPACITIES = (2, 3, 4)
ALLOWED = set("binary cast compare extract gep load phi select term".split()) | {
    "dx.op." + call for call in """
    groupId.i32 flattenedThreadIdInGroup.i32 waveReadLaneFirst.i32
    setMeshOutputCounts emitIndices storeVertexOutput.i32 storeVertexOutput.f32
    binary.f32 binary.i32 binaryWithTwoOuts.i32 tertiary.f32 tertiary.i32
    unary.f32 legacyF16ToF32 legacyF32ToF16 annotateHandle createHandleFromBinding
    createHandleFromHeap cbufferLoadLegacy.i32 getDimensions sampleLevel.f32
    textureGather.f32 textureLoad.f32 bufferLoad.f32 rawBufferLoad.f32 rawBufferLoad.i32
    """.split()
}


def decode(blob):
    require(0 < len(blob) <= dx.MAX_BYTES, "unexpected binary length")
    chunks, rec = hot.parts(blob, "Ms")
    types, values, decl = dx.declarations(rec)
    named, props, signatures, kinds = hot.metadata(rec, values)
    ops = hot.instructions(rec, types, values)
    require(named["dx.shaderModel"] == ("ms", num(6), num(6))
            and named["dx.resources"][1] is None, "expected MS 6.6 without UAVs")
    psv = chunks[b"PSV0"]
    count = dx.u32(psv, 52)
    require(dx.u32(psv, 0) == 48 and psv[28] == 13 and dx.u32(psv, 56) == 24
            and 1 <= count <= (len(psv)-60)//24, "bad mesh PSV")
    items = [struct.unpack_from("<6I", psv, 60 + 24*i) for i in range(count)]
    require(all(entry[0] in range(1, 6) for entry in items)
            and [e for e in items if e[:3] == (2, 0, 0)] == [(2, 0, 0, 0, 13, 0)],
            "unknown PSV, UAV or ambiguous b0")
    functions = dict(decl[-1])
    require([name for name, args in functions.items() if args[2] == 0] == ["main"]
            and types[functions[GROUP][0]] == (21, (0, 3, 3, 3))
            and types[3] == (7, (32,)), "unknown function or group signature")
    require(all(op.traits[2] == functions[op.name][0] for op in ops
                if op.name.startswith("dx.op.")), "call declaration mismatch")
    require(all(g[2] == 3 and g[3] is not None for g in decl[0]), "mutable global")
    # Keep all metadata references and types. The decoded named nodes below
    # compare their actual values after constant-pool renumbering.
    shape = tuple((k, a if k != 2 else a[:1]) for k, a in rec[15])
    require(all(len(a) == 2 and (values[a[1]] == ("symbol", "main")
                or values[a[1]][1] == a[0]) for k, a in rec[15] if k == 2),
            "metadata value type")
    b0, *rest = named["dx.resources"][2]
    require(all(item[3:5] != (num(0), num(0)) for item in rest), "duplicate b0")
    width, rem = divmod(dx.integer(b0[6]), 4)
    require(not rem and 0 < width <= 64, "invalid b0 extent")
    stage = SimpleNamespace(abi=(chunks, (shape, kinds), (named, props), decl, rec[17], signatures))
    return width, model.width_abi(stage, width), ops, Counter(values.values())


def control(ops, width):
    """Prove original b0 addressing within a record, conditional on USER_ZERO."""
    require(width in (8, 12, 16), "record must use 2..4 padded rows")
    names = {o.name for o in ops}
    require(names <= ALLOWED and {GROUP, "dx.op.setMeshOutputCounts", "dx.op.emitIndices"} <= names,
            "unreviewed operation, effect or missing mesh output")
    trace = Trace(ops, width)
    for op in ops:
        if op.name == GROUP:
            require(op.args == (num(94), num(0)) and op.result is not None,
                    "preexisting group axis other than X")
        elif op.name == BIND:
            require(model.words(op.args[1])[3] in (0, 2, 3), "UAV or unknown binding")
        elif op.name == ANNOTATE:
            kind, size = model.words(op.args[2])
            require(0 < kind <= 14 and (kind != 13 or size > 0), "unknown or UAV annotation")

    annotation = trace.defs[trace.cb]
    require(trace.users[annotation.args[1]] == [annotation], "escaped b0 binding")
    reads = trace.users[trace.cb]
    require(2 <= len(reads) <= len(ops), "missing b0 reads")
    zero = zero_word = None
    rows, zero_users = [], []
    for i, op in enumerate(reads):
        require(op.name == CB and op.block == 0 and op.result is not None and len(op.args) == 3
                and op.args[:2] == (num(59), trace.cb), "escaped b0 handle")
        address = op.args[2]
        if i == 0:
            row = model.literal(address)
        elif address == zero:
            row = 0
            zero_users.append(op)
        else:
            add = trace.defs.get(address)
            require(add and add.block == 0 and add.name == "binary" and add.traits == (0,)
                    and len(add.args) == 2 and add.args[1] == zero
                    and trace.users[address] == [op], "unknown dynamic row")
            row = model.literal(add.args[0])
            zero_users.append(add)
        require(row in range(width//4), "out-of-bounds b0 row")
        rows.append(row)
        users = trace.users[op.result]
        require(users and (i or len(users) == 1), "missing or ambiguous bootstrap")
        for ex in users:
            require(ex.name == "extract" and ex.result is not None and ex.args == (op.result,)
                    and ex.traits in ((0,), (1,), (2,), (3,)), "unexpected b0 consumer")
            word = row*4 + ex.traits[0]
            if i == 0:
                require(ex.block == 0, "non-entry bootstrap")
                zero, zero_word = ex.result, word
            else:
                require(word != zero_word, "bootstrap reused as data")
    require(Counter(trace.users[zero]) == Counter(zero_users), "escaped USER_ZERO")
    return trace, reads, rows, zero_word


def checked_capacity(capacity):
    require(type(capacity) is int and capacity in CAPACITIES, "expected capacity 2, 3 or 4")
    return capacity


def compare_ops(before, after, width, capacity=CAPACITY):
    capacity = checked_capacity(capacity)
    trace, reads, rows, zero = control(before, width)
    stride = width//4
    first = before.index(reads[0])
    require(len(after) >= len(before)+2 and len(after) > first+1, "missing row edits")
    # Negative IDs are private placeholders. Final comparison resolves every
    # SSA value to its instruction's ordinal, including forward phi references.
    require(all((o.result is None or o.result >= 0)
                and all(not isinstance(a, int) or a >= 0 for a in o.args)
                for o in before + after), "negative SSA reference")
    expected = []
    scale = after[first+1]
    shift = scale.traits == (7,)
    require(not shift or stride in (2, 4), "non-power-of-two row shift")
    indexes = {op.result: i for i, op in enumerate(reads)}
    folded = False
    for op in before:
        if op.result == trace.cb:
            code, raw, (agg, ty, (kind, size)) = op.args
            require(size == num(width*4), "wrong b0 size")
            props = agg, ty, (kind, num(width*4*capacity))
            op = replace(op, args=(code, raw, props))
        if op.result in indexes:
            i = indexes[op.result]
            if i == 0:
                expected.append(Op(0, GROUP, trace.decls[GROUP], (num(94), num(1)), -1))
                expected.append(Op(0, "binary", (7,) if shift else (2,),
                                   (-1, num(stride.bit_length()-1 if shift else stride)), -2))
            at = op.args[2]
            require(len(expected) < len(after), "missing b0 load")
            if at == num(0) and after[len(expected)].name == CB:
                # Only a literal zero can disappear. A read of USER_ZERO
                # must retain its SSA dependency even though its value is 0.
                folded = True
                source = -2
            else:
                source = -3-i
                expected.append(Op(0, "binary", (0,), (at, -2), source))
            op = replace(op, args=(*op.args[:2], source))
        expected.append(op)
    require(len(expected) == len(after), "unmodeled instruction count")
    try:
        for i, (a, b) in enumerate(zip(model.normalized(expected), model.normalized(after), strict=True)):
            require(a == b, f"unexpected operation or edge at {i}")
    except KeyError as error:
        raise ValueError("missing SSA definition") from error
    return {
        "capacity": capacity, "record_dwords": width, "stride_rows": stride,
        "batch_dwords": width*capacity, "scale": "shl" if shift else "mul",
        "bootstrap_dword": zero, "folded_literal_zero": folded, "local_rows": rows,
        "group_x_sites": sum(o.name == GROUP for o in before),
        "phi_edges": sum(len(o.args) for o in before if o.name == "phi"),
        "blocks": sum(o.name == "term" for o in before),
        "base_ops": len(before), "batch_ops": len(after),
    }


def compare(before: bytes, after: bytes, capacity=CAPACITY):
    capacity = checked_capacity(capacity)
    try:
        width, abi, original, old = decode(before)
        enlarged, other, trial, new = decode(after)
        require(enlarged == width*capacity and abi == other, "unrelated ABI or extent change")
        result = compare_ops(original, trial, width, capacity)
        # The emitter can retain the stale *constant* annotation. Forbid
        # unknown pool additions even if they never reach an instruction.
        old_cb = Trace(original, width)
        new_cb = Trace(trial, enlarged)
        old_props = old_cb.defs[old_cb.cb].args[2]
        new_props = new_cb.defs[new_cb.cb].args[2]
        factor = width//4 if result["scale"] == "mul" else (width//4).bit_length()-1
        extra = Counter({v: 1 for v in (new_props, num(enlarged*4), num(1), num(factor)) if v not in old})
        require(new-old <= extra and old-new <= Counter([old_props, num(width*4)]),
                "unexpected constant-pool change")
    except (IndexError, KeyError, TypeError, struct.error) as error:
        raise ValueError("unsupported mesh module") from error
    return dict(base_sha256=sha256(before).hexdigest(), batch_sha256=sha256(after).hexdigest(), **result)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--pair", action="append", nargs=2, required=True, type=Path,
                        metavar=("BASE", "BATCH"))
    parser.add_argument("--capacity", action="append", choices=tuple(map(str, CAPACITIES)),
                        help="expected records in the batch root (default 4)")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if args.capacity and len(args.capacity) != 1:
        parser.error("specify --capacity at most once")
    capacity = int(args.capacity[0]) if args.capacity else CAPACITY
    try:
        pairs = []
        for old, new in args.pair:
            row = compare(hot.joint.read(old), hot.joint.read(new), capacity)
            require(all(r["base_sha256"] != row["base_sha256"] for r in pairs), "duplicate base")
            pairs.append(row)
        report = json.dumps({"scope": "static supplied MS file pairs only", "pairs": pairs},
                            indent=2, sort_keys=True)
        if args.out:
            with args.out.open("x", encoding="utf-8") as stream:
                print(report, file=stream)
        else:
            print(report)
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
