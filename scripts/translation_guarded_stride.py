"""Independent structural comparison of the SDK-validated guarded-stride archive.

Run python -IB scripts/translation_guarded_stride.py <pilot-dynamic-01> <guarded-archive-01>.
The control digest pins all 33 files, including both original and relocated pixel
programs. Decode the bitcode, check the dimension query, unsigned branch proof,
exact fast vector widths and each scalar-to-phi edge. Invert the rewrite and
compare the complete residual instruction and control-flow graph, including
backedges, precision flags, side effects and wave operations. Require identical
resources, signatures and metadata up to the one added declaration and types.

Scope: valid compiled inputs from the trusted SDK test, a valid immutable
directly indexed RAW SRV and defined DXIL executions. The check proves an
IR correspondence. It cannot verify live descriptor contents, actual wave
reconvergence, driver code generation, pixels, loop visits or performance.
"""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import require


MANIFEST = "ed9e5bbd93a7296503f99707cf5f49942f46bfa84452dca1b96bd6d8ce3d326b"
MS = "adc5c689b0552cc2"
EXPECTED = {
    f"{MS}.{ps}.8.{mode}.dxil"
    for ps in ("64ea0f3428db6a24", "d3bf7d8dc468a3d7")
    for mode in ("base", "shifted")
}
RAW = "dx.op.rawBufferLoad.f32"
DIM = "dx.op.getDimensions"
INT = "dx.op.binary.i32"
LIMIT = 0x7fff_ffc0
UNDEF = (3, 3, ())
MASKS = (15, 15, 15, 15, 7)


def num(value, ty=3):
    """Literal integer with exact type and signed VBR bits, never an SSA id."""
    return (4, ty, (value << 1,))


def call(ty):
    return (0, 32768, ty)


def check(op, name, traits, *args):
    require((op.name, op.traits, op.args) == (name, traits, args)
            and (op.result is None) == (name == "term"),
            f"expected {name} at block {op.block} result {op.result}")
    return op.result


def layout(before, after):
    """Only the dimensions struct, function type, pointer and declaration may be new."""
    sf, psv, md, record, types, outputs = before.abi
    # The pinned writer emits 13 final records for UserData, RootCbv,
    # ByteAddressBuffer, dependency array and i64 after all calls.
    at = len(types)-13
    base = sum(k not in (1, 19) for k, _ in types[:at])
    require(base in (48, 50), "unexpected type insertion point")
    def renumber(t):
        return t + 3 if t >= base else t

    table = [(1, (types[0][1][0]+3,)), *types[1:at],
             (19, tuple(b"dx.types.Dimensions")), (20, (0, 3, 3, 3, 3)),
             (21, (0, base, 3, 6, 3)), (8, (base+1, 0))]
    for kind, values in types[at:]:
        if kind == 20:
            values = values[:1] + tuple(map(renumber, values[1:]))
        elif kind == 8:
            values = (renumber(values[0]), *values[1:])
        else:
            require(kind in (11, 19, 7), "unsupported trailing type")
        table.append((kind, values))

    def metadata(x):
        if isinstance(x, dict):
            return {k: metadata(v) for k, v in x.items()}
        if isinstance(x, tuple):
            if len(x) == 3 and x[0] in (3, 4, 6, 7) and type(x[1]) is int:
                return (x[0], renumber(x[1]), x[2])
            return tuple(map(metadata, x))
        return x

    decl = (DIM, (base+1, 0, 1, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0))
    funcs = record[:-1] + (record[-1] + (decl,),)
    require((sf, psv, metadata(md), funcs, table, outputs) == after.abi,
            "unexpected type, declaration, shader flag or resource metadata")
    require((before.deps, before.rows, before.accesses) ==
            (after.deps, after.rows, after.accesses), "changed signature or dependency")
    return base+1


class Graph:
    """Validate all SSA uses with predecessor-edge semantics for phis."""

    def __init__(self, ops):
        self.blocks = []
        self.defs = {}
        sites = {}
        current = []
        for op in ops:
            require(op.block == len(self.blocks), "block numbering or terminator")
            if op.result is not None:
                require(type(op.result) is int and op.result not in sites, "duplicate definition")
                self.defs[op.result] = op
                sites[op.result] = (op.block, len(current))
            current.append(op)
            if op.name == "term":
                require(op.result is None and len(op.traits) <= 2
                        and len(op.args) == int(len(op.traits) == 2), "bad branch")
                self.blocks.append(current)
                current = []
        n = len(self.blocks)
        require(not current and 0 < n < 256, "unsupported CFG size")
        self.pred = [set() for _ in range(n)]
        for b, block in enumerate(self.blocks):
            for target in block[-1].traits:
                require(0 < target < n and b not in self.pred[target], "bad edge")
                self.pred[target].add(b)
        # RPO as written by Puffin, with a forward edge reaching every non-entry block.
        require(all(any(p < b for p in self.pred[b]) for b in range(1, n)), "unreachable block")
        dom = [{0}] + [set(range(n)) for _ in range(1, n)]
        changed = True
        while changed:
            changed = False
            for b in range(1, n):
                now = {b} | set.intersection(*(dom[p] for p in self.pred[b]))
                if dom[b] != now:
                    dom[b] = now
                    changed = True

        def use(arg, b, pos):
            if type(arg) is int:
                require(arg in sites, "dangling SSA reference")
                source, slot = sites[arg]
                require(source in dom[b] and (source != b or slot < pos), "dominance violation")

        for b, block in enumerate(self.blocks):
            body = False
            for pos, op in enumerate(block):
                if op.name == "phi":
                    labels = op.traits[1:]
                    require(not body and len(labels) == len(op.args) == len(self.pred[b])
                            and set(labels) == self.pred[b], "invalid phi edge")
                    for arg, source in zip(op.args, labels):
                        use(arg, source, len(self.blocks[source])-1)
                else:
                    body = True
                    for arg in op.args:
                        use(arg, b, pos)


def raw(op, handle, address, mask):
    return check(op, RAW, call(25), num(139), handle, address, UNDEF, num(mask, 2), num(4))


def root(defs, value):
    word = defs[value]
    require(word.name == "extract" and word.traits in ((0,), (1,), (2,), (3,)), "not a root lane")
    row = defs[word.args[0]]
    cbv = row.args[1]
    check(row, "dx.op.cbufferLoadLegacy.i32", call(21), num(59), cbv, row.args[2])
    ann = defs[cbv]
    bound = defs[ann.args[1]]
    check(ann, "dx.op.annotateHandle", call(19), num(216), bound.result, ann.args[2])
    require(ann.args[2][2][0] == num(13), "not a CBV")
    check(bound, "dx.op.createHandleFromBinding", call(17), num(217),
          (7, 8, (num(0), num(0), num(0), num(2, 2))), num(0), num(0, 1))
    return cbv


def source(graph, head, first):
    """Recover the original equation from the first scalar, before any transformation."""
    d = graph.defs
    clamp, _, load = graph.blocks[head][first:first+3]
    _, off, bound = clamp.args
    base = d[off].args[0]
    check(d[off], "binary", (0,), base, num(4))
    idx = d[base].args[0]
    check(d[base], "binary", (2,), idx, num(84))
    value = d[idx].args[0]
    check(d[idx], "cast", (3, 11), value)
    read = d[d[value].args[0]]
    check(d[value], "extract", (0,), read.result)
    raw(read, read.args[1], read.args[2], 1)
    bias = d[bound].args[1]
    check(d[bound], "binary", (1,), num(LIMIT), bias)
    shr = d[bias].args[0]
    check(d[bias], "binary", (10,), shr, num(12))
    word = d[shr].args[0]
    check(d[shr], "binary", (8,), word, num(26))
    handle = load.args[1]
    create = d[d[handle].args[1]]
    check(d[handle], "dx.op.annotateHandle", call(19), num(216), create.result, (7, 7, (num(11), num(0))))
    slot = create.args[1]
    check(create, "dx.op.createHandleFromHeap", call(27), num(218), slot, num(0, 1), num(0, 1))
    require(root(d, slot) == root(d, word), "different b0 handles")
    return base, bias, handle, bound, off


def guard(query, tail, base, handle, dim_type, slow, fast):
    """Prove safety without evaluating the guard in wrapped arithmetic.

    c = min(length, LIMIT+4). Unsigned base < max(c,91)-91 implies
    c>=92 and base+92<=c, with the addition here in the integers.
    Therefore for all original fields 4..76 and bias in {0,4,8,12},
    base+field+bias+4 <= length and base+field+bias <= LIMIT.
    No wrap, clamp or partial vector is possible. The comparison must
    directly feed the per-lane branch, with no active-lane vote.
    """
    q, x, cap, floor, threshold = query
    check(q, DIM, call(dim_type), num(72), handle, UNDEF)
    check(x, "extract", (0,), q.result)
    check(cap, INT, call(23), num(40), x.result, num(LIMIT+4))
    check(floor, INT, call(23), num(39), cap.result, num(91))
    check(threshold, "binary", (1,), floor.result, num(91))
    compare, branch = tail
    check(compare, "compare", (36,), base, threshold.result)
    check(branch, "term", (fast, slow), compare.result)


def vectors(block, base, bias, handle, join):
    # Each masked result maps to a specific scalar, in order. In
    # particular mask 7 at offset 68 does not fetch the next dword.
    require(len(block) == 31, "extra operation on vector edge")
    biased = check(block[0], "binary", (0,), base, bias)
    lanes = []
    i = 1
    for offset, mask in zip((4, 20, 36, 52, 68), MASKS):
        at = check(block[i], "binary", (0,), biased, num(offset))
        load = raw(block[i+1], handle, at, mask)
        i += 2
        for lane in range(mask.bit_count()):
            lanes.append(check(block[i], "extract", (lane,), load))
            i += 1
    check(block[i], "term", (join,))
    return lanes


def compare(old_ops, new_ops, dim_type):
    before, after = Graph(old_ops), Graph(new_ops)
    a, b = before.blocks, after.blocks
    queries = [op for op in new_ops if op.name == DIM]
    require(not any(op.name == DIM for op in old_ops) and len(queries) == 1,
            "expected exactly one new dimension query")
    pre = queries[0].block
    head, slow, fast, join = range(pre+1, pre+5)
    require(len(b) == len(a)+3 and len(new_ops) == len(old_ops)+58, "unexpected CFG or code growth")
    require(len(a[pre]) == 1 and len(b[pre]) == 6 and len(b[slow]) == 95,
            "wrong preheader or scalar length")
    check(a[pre][-1], "term", (head,))
    check(b[slow][-1], "term", (join,))
    require(len(before.pred[head]) == 2 and pre in before.pred[head]
            and max(before.pred[head]) > head, "not the control loop")
    require(after.pred[slow] == after.pred[fast] == {head}
            and after.pred[join] == {slow, fast}, "unexpected edge in diamond")
    first = len(b[head])-2
    require(0 < first < len(a[head])-94, "missing control scalar region")
    base, bias, handle, bound, off = source(before, head, first)
    # Account for all control records, including the one cast that moved
    # to the join. No reassociation or removal is allowed in the slow arm.
    fields = []
    deferred = []
    pos = first
    original = a[head]
    for ordinal in range(19):
        if ordinal:
            off = check(original[pos], "binary", (0,), base, num(4*(ordinal+1)))
            pos += 1
        clip = check(original[pos], INT, call(23), num(40), off, bound)
        at = check(original[pos+1], "binary", (0,), clip, bias)
        data = raw(original[pos+2], handle, at, 1)
        fields.append(check(original[pos+3], "extract", (0,), data))
        pos += 4
        if original[pos].name == "cast" and ordinal != 18:
            check(original[pos], "cast", (3, 11), fields[-1])
            deferred.append(pos)
            pos += 1
    require(len(deferred) == 1, "unknown operations between original scalar reads")
    # Reconstruct the original schedule in the transformed stream. Incoming
    # jumps still point to the old header, outgoing edges now come from join.
    def entry(n):
        return n if n <= head else n+3

    def end(n):
        return join if n == head else entry(n)

    restored = [b[entry(i)] for i in range(len(a))]
    restored[pre] = b[pre][-1:]
    body = b[head][:-2] + b[slow][:-1]
    body.insert(deferred[0], b[join][19])
    restored[head] = body + b[join][20:]
    pairs = []
    mapping = {}
    for old, new in zip(a, restored, strict=True):
        require(len(old) == len(new), "changed residual block length")
        for left, right in zip(old, new):
            require((left.result is None) == (right.result is None), "changed result arity")
            if left.result is not None:
                mapping[left.result] = right.result
            pairs.append((left, right))

    guard(b[pre][:-1], b[head][-2:], mapping[base], mapping[handle], dim_type, slow, fast)
    lanes = vectors(b[fast], mapping[base], mapping[bias], mapping[handle], join)
    for i, field in enumerate(fields):
        # All old consumers must now see this exact phi. In particular
        # the interleaved bitcast cannot quietly switch vector lanes.
        mapping[field] = check(b[join][i], "phi", (4, fast, slow), lanes[i], mapping[field])

    for left, right in pairs:
        traits = left.traits
        if left.name == "term":
            traits = tuple(map(entry, traits))
        if left.name == "phi":
            traits = traits[:1] + tuple(map(end, traits[1:]))
        args = tuple(mapping[v] if type(v) is int else v for v in left.args)
        require((left.name, traits, args) == (right.name, right.traits, right.args),
                f"changed residual at block {left.block} result {left.result}")
    return {"original_ops": len(old_ops), "candidate_ops": len(new_ops),
            "reconstructed_ops": len(pairs), "scalar_fields": len(fields), "vector_masks": MASKS,
            "join_edges": 2*len(fields), "guarded_header": head}


def manifest(folder):
    log = folder.with_name(folder.name+".log").read_text(encoding="utf-8-sig")
    require("test result: ok. 1 passed; 0 failed;" in log and
            "pixel relocation checked=11 accepted=11 linked=4" in log
            and "archived_relocate_pixel ... ok" in log, "missing SDK receipt")
    files = sorted(folder.glob("*.dxil"))
    require(len(files) == 33 and all(p.stat().st_size <= dx.MAX_BYTES for p in files),
            "incomplete archive or oversized binary")
    return {p.name: sha256(p.read_bytes()).hexdigest() for p in files}


def audit(control, candidate):
    a, b = manifest(control), manifest(candidate)
    digest = sha256("".join(f"{k}={v}\n" for k, v in sorted(a.items())).encode("ascii")).hexdigest()
    require(digest == MANIFEST and a.keys() == b.keys(), "control hash or archive names changed")
    changed = {name for name in a if a[name] != b[name]}
    require(changed == EXPECTED, "expected only two ordinary and two shifted pixel rewrites")
    checked = {}
    for name in sorted(changed):
        stages = []
        for folder, digests in ((control, a), (candidate, b)):
            blob = (folder/name).read_bytes()
            require(sha256(blob).hexdigest() == digests[name], "archive changed during inspection")
            stages.append(dx.parse(blob, False))
        left, right = stages
        result = compare(left.ops, right.ops, layout(left, right))
        checked[name] = dict(control=a[name], candidate=b[name], **result)
    return dict(control_manifest=digest, identical=len(a)-len(changed), checked=checked)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    print(json.dumps(audit(args.control, args.candidate), indent=2))
