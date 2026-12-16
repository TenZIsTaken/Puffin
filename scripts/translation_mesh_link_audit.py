"""Audit the six private mesh/pixel pairs without executing or compiling DXIL.

Run python -B scripts/translation_mesh_link_audit.py PATH on a fresh folder of
<mesh-prefix>.{plain,quad}.{ms,ps}.{before,after}.dxil. Only the unchanged 4d13
pair may omit both after files. Require SDK-validated Puffin output from the
same compiler settings, with only the link experiment toggled. Keep the files
private. The report includes hashes, never shader code.

The reader is deliberately specific to Puffin's unabridged LLVM records, SM6.6
and these signatures. Reconstruct the interface from metadata, PSV and ISG/OSG.
Independently derive which generic columns to retain from actual PS operations.
Check the exact ordered ABI, interpolation, masks, dependencies, linked column
mapping and retained SSA data flow, including calls, memory and control edges.
Allow dead pure producers, an unused integer output declaration, independent
local arithmetic reordering and adjacent output regions proved to have exactly
the same true lanes. Fail closed on unsupported rewrites. This is a structural comparison
of supplied files. It does not validate their source identity, DXIL legality,
PSO selection, rasterizer behavior, performance or representative game output.
"""
import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass, replace
from hashlib import sha256
import json
from pathlib import Path
import struct


# Physical coordinates in the original rows, relative to each element.
EXPECTED = {
    "4d13d75c51c8ffca": set(),
    "b7a81f5b96f4ca93": {("COLOR", 1, 3), ("TEXCOORD", 10, 2)},
    "adc5c689b0552cc2": {("TEXCOORD", 0, 2), ("TEXCOORD", 0, 3),
                         ("TEXCOORD", 5, 0), ("TEXCOORD", 6, 2)},
}
MAX_BYTES = 512 * 1024
SYSTEM = {0: 0, 3: 1, 6: 2, 13: 9, 16: 64, 28: 23}
COMP = {1: 1, 5: 1, 4: 2, 9: 3}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def u32(data, i):
    return struct.unpack_from("<I", data, i)[0]


def container(blob, mesh):
    tags = [b"SFI0", b"ISG1", b"OSG1"] + ([b"PSG1"] if mesh else []) + [b"PSV0", b"HASH", b"DXIL"]
    require(len(blob) <= MAX_BYTES and blob[:4] == b"DXBC"
            and struct.unpack_from("<3I", blob, 20) == (1, len(blob), len(tags)), "invalid container")
    pos = 32 + 4 * len(tags)
    parts = {}
    for i, tag in enumerate(tags):
        require(u32(blob, 32 + 4 * i) == pos and blob[pos:pos+4] == tag, "unexpected part")
        end = pos + 8 + u32(blob, pos + 4)
        require(end <= len(blob), "short part")
        parts[tag] = blob[pos+8:end]
        pos = end
    dxil = parts[b"DXIL"]
    stage = 13 if mesh else 0
    require(pos == len(blob) and len(dxil) % 4 == 0 and len(parts[b"SFI0"]) == 8
            and parts[b"HASH"] == bytes(20) and struct.unpack_from("<II4sIII", dxil)
            == (stage << 16 | 0x66, len(dxil) // 4, b"DXIL", 0x106, 16, len(dxil) - 24),
            "unexpected stage, size or hash part")
    return parts


def records(data):
    """LLVM bitstream subset used by emit/bitcode.rs. No abbreviation tables."""
    require(data[:4] == b"BC\xc0\xde" and len(data) <= MAX_BYTES, "expected bitcode")
    at = 32
    out = defaultdict(list)

    def bits(n):
        nonlocal at
        start, offset = divmod(at, 8)
        at += n
        require(at <= len(data) * 8, "short record")
        return (int.from_bytes(data[start:start+8], "little") >> offset) & ((1 << n) - 1)

    def number(n):
        value = 0
        for shift in range(0, 64, n-1):
            digit = bits(n)
            value |= (digit & ((1 << (n-1)) - 1)) << shift
            if digit < 1 << (n-1):
                return value
        raise ValueError("oversized VBR")

    def block(parent):
        nonlocal at
        tag, width = number(8), number(4)
        require((parent == 0 and tag == 8 or parent == 8 and tag in (9, 10, 11, 12, 14, 15, 17))
                and (tag == 15 or tag not in out) and width in (3, 4), "unknown or duplicate block")
        at = (at + 31) & ~31
        count = bits(32)
        end = at + count * 32
        require(end <= len(data) * 8, "bad block length")
        while at < end:
            code = bits(width)
            if code == 0:
                at = (at + 31) & ~31
                require(at == end, "trailing block bytes")
                return
            if code == 1:
                block(tag)
            else:
                require(code == 3, "abbreviated record")
                key, n = number(6), number(6)
                require(n < 65536, "oversized record")
                out[tag].append((key, tuple(number(6) for _ in range(n))))
        raise ValueError("unterminated block")

    require(bits(2) == 1, "missing module")
    block(0)
    require(at == len(data)*8 and out[8][0] == (1, (1,)), "unexpected module")
    return out


def signed(n):
    return -(n >> 1) if n & 1 else n >> 1


def declarations(rec):
    # Values are tagged so SSA numbers, types, constants and symbols cannot collide.
    types = [r for r in rec[17] if r[0] not in (1, 19)]
    symbols = {a[0]: bytes(a[1:]).decode("ascii") for k, a in rec[14] if k == 1}
    base = sum(k in (7, 8) for k, _ in rec[8])
    require(len(symbols) == len(set(symbols.values())) == base == len(rec[14])
            and set(symbols) == set(range(base)), "bad symbol table")
    values = {v: ("symbol", s) for v, s in symbols.items()}
    ty = None
    for k, args in rec[11]:
        if k == 1:
            ty, = args
            continue
        require(ty is not None and ty < len(types) and k in (3, 4, 6, 7), "unknown constant")
        values[len(values)] = (k, ty, args)
    for j in range(base, len(values)):
        k, ty, args = values[j]
        if k == 7:
            parts = tuple(values[v] for v in args)
            require(all(a[0] == 4 for a in parts), "unexpected aggregate")
            values[j] = k, ty, parts
    globals_ = []
    for k, args in rec[8]:
        if k == 7:
            ty, attrs, init, *tail = args
            globals_.append((symbols[len(globals_)], ty, attrs, values[init - 1] if init else None, *tail))
    # Function numbers change when the last use of one overload disappears.
    # Pair declarations by name, retaining their full records and order.
    funcs = tuple((symbols[len(globals_) + i], args)
                  for i, args in enumerate(a for k, a in rec[8] if k == 8))
    abi = (tuple(globals_), [x for x in rec[8] if x[0] not in (7, 8)], rec[9], rec[10], funcs)
    return types, values, abi


def integer(value):
    require(isinstance(value, tuple) and value[0] == 4 and len(value[2]) == 1, "expected integer constant")
    return signed(value[2][0])


def metadata(rec, values):
    md, named, pending = [], {}, None
    for kind, args in rec[15]:
        if kind == 1:
            md.append(bytes(args).decode("ascii"))
        elif kind == 2:
            md.append(values[args[1]])
        elif kind == 3:
            md.append(tuple(md[v - 1] if v else None for v in args))
        elif kind == 4:
            pending = bytes(args).decode("ascii")
        elif kind == 10:
            require(pending and pending not in named and len(args) == 1, "unknown named metadata")
            named[pending] = md[args[0]]
            pending = None
        else:
            require(kind == 6, "unknown metadata record")
    entry, name, sigs, resources, props = named.pop("dx.entryPoints")
    require(entry == ("symbol", "main") and name == "main" and resources == named["dx.resources"], "entry metadata")
    view, = named.pop("dx.viewIdState")
    require(view[0] == 7, "view dependency metadata")
    return sigs, tuple(integer(a) & 0xffffffff for a in view[2]), view[1], (named, props)


@dataclass(frozen=True)
class Element:
    name: str
    index: int
    row: int
    col: int
    width: int
    kind: int
    component: int
    interp: int
    used: int

    @property
    def key(self):
        return self.name, self.index

    @property
    def mask(self):
        return (1 << self.width) - 1


def elements(md):
    out = []
    for j, (idx, name, comp, kind, indices, interp, rows, width, row, col, mask) in enumerate(md or ()):
        require(integer(idx) == j and integer(rows) == 1 and len(indices) == 1
                and (not mask or integer(mask[0]) == 3), "signature metadata")
        e = Element(name, integer(indices[0]), integer(row) & 0xffffffff, integer(col) & 255,
                    integer(width), integer(kind), integer(comp), integer(interp), integer(mask[1]) if mask else 0)
        require(1 <= e.width <= 4 and 0 <= e.used <= e.mask and e.kind in SYSTEM and e.component in COMP
                and ((e.col + e.width <= 4 and e.row < 32)
                     or (e.row, e.col, e.kind) == (0xffffffff, 255, 28)), "unknown element shape")
        out.append(e)
    require(len({e.key for e in out}) == len(out), "duplicate element")
    return out


def span(elements):
    return max((4 * e.row + e.col + e.width for e in elements if e.row != 0xffffffff), default=0)


def string(data, at):
    return data[at:data.index(0, at)].decode("ascii")


def check_signature(data, rows, inputs):
    require(struct.unpack_from("<II", data) == (len(rows), 8), "signature count")
    for i, e in enumerate(sorted(rows, key=lambda e: (e.row, e.col))):
        stream, off, index, kind, comp, row, mask, rw, ext, precision = struct.unpack_from("<6IBBHI", data, 8 + 32*i)
        col = e.col if e.row != 0xffffffff else 0
        usage = e.used << col
        require((stream, string(data, off), index, kind, comp, row, mask, rw, ext, precision)
                == (0, e.name, e.index, SYSTEM[e.kind], COMP[e.component], e.row, e.mask << col,
                    usage if inputs else usage ^ 15, 0, 0), "signature mismatch")


def check_psv(data, mesh, ins, outs, view):
    ni, no = span(ins), span(outs)
    require(0 < no <= 128 and ni <= 128 and u32(data, 0) == 48 and data[28] == (13 if mesh else 0)
            and data[32:37] == bytes([len(ins), len(outs), 0, (ni+3)//4, (no+3)//4]), "PSV header")
    if mesh:
        require(not ins and view == (0, no, 0) and struct.unpack_from("<HH", data, 16) == (128, 128)
                and struct.unpack_from("<III", data, 40) == (128, 1, 1), "unsupported mesh profile")
    count = u32(data, 52)
    require(count and u32(data, 56) == 24, "PSV resources")
    at = 60 + 24 * count
    fixed = (data[:32], data[37:at])
    n = u32(data, at)
    names = data[at+4:at+4+n]
    at += 4 + n
    n = u32(data, at)
    indices = data[at+4:at+4+4*n]
    at += 4 + 4*n
    require(u32(data, at) == 16, "PSV element size")
    at += 4
    for e in ins + outs:
        name, index, rows, reg, cols, kind, comp, mode, rest = struct.unpack_from("<II6BH", data, at)
        start, alloc = (e.row, 64 | e.col << 4) if e.row != 0xffffffff else (0, 0)
        require((string(names, name), u32(indices, 4 * index), rows, reg, cols, kind, comp, mode, rest)
                == ("" if e.kind else e.name, e.index, 1, start, alloc | e.width, e.kind, COMP[e.component],
                    e.interp, 0), "PSV element mismatch")
        at += 16
    if mesh:
        require(at == len(data), "mesh PSV tail")
        return fixed, ()
    require(view[:2] == (ni, no) and no <= 32 and len(view) == 2+ni and all(v < 1 << no for v in view[2:]),
            "unexpected view dependency shape")
    deps = view[2:] + (0,) * (-ni % 4)
    require(data[at:] == struct.pack(f"<{len(deps)}I", *deps), "PSV dependencies")
    return fixed, deps


@dataclass(frozen=True)
class Op:
    block: int
    name: str
    traits: tuple
    args: tuple
    result: int | None

    @property
    def pure(self):
        return self.result is not None and self.name in {
            "binary", "cast", "phi", "compare", "select", "extract",
            "dx.op.tertiary.f32", "dx.op.tertiary.i32",
        }


def instructions(rec, types, values, rows, mesh):
    """Label signature calls by their physical semantic rather than transient ID."""
    ops, accesses = [], Counter()
    n = len(values)
    block = 0
    total, = rec[12][0][1]
    require(rec[12][0][0] == 1 and 1 <= total < 1024, "expected one entry point")
    for code, r in rec[12][1:]:
        result = code not in (10, 11, 44)
        traits = ()
        if code == 34:
            require(r[:2] == (0, 32768) and types[r[2]][0] == 21, "call header")
            _, ret, *params = types[r[2]][1]
            result = types[ret][0] != 2
            tag, name = values[n - r[3]]
            require(tag == "symbol" and name.startswith("dx.op.") and len(params) == len(r) - 4, "call type")
            traits, rel = r[:3], r[4:]
        elif code == 16:
            require(len(r) >= 3 and len(r) % 2 == 1, "phi operands")
            name, traits, rel = "phi", r[::2], tuple(map(signed, r[1::2]))
        elif code in (10, 11):
            require((code == 10 and not r) or (code == 11 and len(r) in (1, 3)), "bad terminator")
            name, traits, rel = "term", r[:2], r[2:]
        elif code == 43:
            name, traits, rel = "gep", r[:2], r[2:]
        else:
            name, count = {2: ("binary", 2), 3: ("cast", 1), 20: ("load", 1), 26: ("extract", 1),
                           28: ("compare", 2), 29: ("select", 3), 44: ("store", 2)}[code]
            traits, rel = r[count:], r[:count]
        args = tuple(values.get(n-d, n-d) for d in rel)
        if code == 34:
            opcode = integer(args[0])
            # Reject any unsupported signature operation on either side.
            if opcode in (4, 87, 88, 89, 137, 171, 172) or name.startswith((
                    "dx.op.loadInput", "dx.op.eval", "dx.op.attributeAtVertex", "dx.op.storeVertexOutput",
                    "dx.op.storePrimitiveOutput")):
                prefix = "dx.op.storeVertexOutput." if mesh else "dx.op.loadInput."
                require(opcode == (171 if mesh else 4) and name in (prefix+"f32", prefix+"i32")
                        and len(args) == (6 if mesh else 5) and integer(args[2]) == 0, "unsupported signature call")
                i, c = integer(args[1]), integer(args[3])
                require(0 <= i < len(rows) and 0 <= c < rows[i].width, "invalid signature reference")
                key = *rows[i].key, c
                accesses[key] += 1
                # After checking integer signature operands, compare the original column.
                args = (args[0], ("slot", *key), args[2], *args[4:])
        ops.append(Op(block, name, traits, args, n if result else None))
        n += result
        block += name == "term"
    require(block == total and ops[-1].name == "term", "incomplete body")
    for e in rows:
        if not e.kind:
            read = sum(1 << c for c in range(e.width) if accesses[(*e.key, c)])
            require(read == e.used, "generic operation/usage mismatch")
    return ops, accesses


@dataclass
class Stage:
    rows: list
    ops: list
    accesses: Counter
    deps: tuple
    abi: tuple


def parse(blob, mesh):
    parts = container(blob, mesh)
    rec = records(parts[b"DXIL"][24:])
    types, values, abi = declarations(rec)
    sigs, view, vt, md = metadata(rec, values)
    ins, outs, prims = map(elements, sigs)
    require(not prims, "unexpected primitive outputs")
    check_signature(parts[b"ISG1"], ins, True)
    check_signature(parts[b"OSG1"], outs, False)
    if mesh:
        check_signature(parts[b"PSG1"], [], False)
    fixed, deps = check_psv(parts[b"PSV0"], mesh, ins, outs, view)
    # The final pixel input can shrink the metadata-only dependency array.
    require(types[vt][0] == 11 and types[vt][1][0] == len(view), "view type")
    decl = list(rec[17])
    at = [i for i, (k, _) in enumerate(decl) if k not in (1, 19)][vt]
    decl[at] = (11, ("view", types[vt][1][1]))
    rows = outs if mesh else ins
    abi = (parts[b"SFI0"], fixed, md, abi, decl, ins if mesh else outs)
    ops, access = instructions(rec, types, values, rows, mesh)
    return Stage(rows, ops, access, deps, abi)


def dead_columns(mesh, pixel):
    def generic(stage):
        return {e.key: e for e in stage.rows if e.kind == 0}
    inputs = generic(pixel)
    outputs = generic(mesh)
    require(outputs.keys() == inputs.keys(), "unmatched generic declarations")
    drop = set()
    for key, e in outputs.items():
        ps = inputs[key]
        require((e.row, e.col, e.width, e.component) == (ps.row, ps.col, ps.width, ps.component)
                and e.used == e.mask, "unexpected generic interface")
        for c in range(e.width):
            slot = (*key, c)
            require(mesh.accesses[slot] == 1, "missing or repeated generic store")
            if not pixel.accesses[slot]:
                drop.add(slot)
    return drop


def compact(stage, drop):
    remaining, mapping = [], {}
    deps = [0] * len(stage.deps)
    for e in stage.rows:
        kept = [c for c in range(e.width) if (*e.key, c) not in drop]
        if kept:
            mask = 0
            for dst, src in enumerate(kept):
                mapping[(*e.key, dst)] = (*e.key, src)
                mask |= (e.used >> src & 1) << dst
                if deps and e.row != 0xffffffff:
                    start = e.row * 4 + e.col
                    deps[start + dst] = stage.deps[start + src]
            remaining.append(replace(e, width=len(kept), used=mask))
    return remaining, mapping, tuple(deps[:4*((span(remaining)+3)//4)])


def check_abi(before, after, drop):
    if before.abi == after.abi:
        return None
    # adc5 has exactly one integer output. When it is removed, the compiler
    # omits its prototype. Do not relax checks for any other declaration.
    symbol = "dx.op.storeVertexOutput.i32"
    calls = [op for op in before.ops if op.name == symbol]
    require(calls and all(op.args[1][1:] in drop for op in calls)
            and all(op.name != symbol for op in after.ops), "unexpected ABI change")
    parts = list(before.abi)
    decl = list(parts[3])
    funcs = decl[-1]
    record, = [r for name, r in funcs if name == symbol]
    require(record[2] == 1 and all(op.traits[2] == record[0] for op in calls), "wrong output prototype")
    decl[-1] = tuple(pair for pair in funcs if pair[0] != symbol)
    parts[3] = tuple(decl)
    require(tuple(parts) == after.abi, "additional ABI or declaration change")
    return symbol


def export_regions(ops):
    """Compare adjacent output tails as one ordered sequence for the same lanes.

    First test p chooses stores T or skips to J. T falls straight into J.
    J retests the very same SSA result and chooses stores U on true. Neither
    store block nor J has another entrance, and no other effect intervenes.
    Move only the audit labels of U's stores to the end of T. All branches and
    conditions are still compared exactly. A different guard cannot match.
    """
    blocks, pred, owner = defaultdict(list), defaultdict(set), {}
    for op in ops:
        blocks[op.block].append(op)
        if op.result is not None:
            owner[op.result] = op.block
        if op.name == "term":
            for target in op.traits:
                pred[target].add(op.block)

    def output(op):
        return op.name in ("dx.op.storeVertexOutput.i32", "dx.op.storeVertexOutput.f32")

    changes = []
    for p, body in blocks.items():
        if len(body) != 2 or body[0].name != "compare" or body[0].traits != (36,):
            continue
        test = body[1]
        if test.name != "term" or len(test.traits) != 2 or test.args != (body[0].result,):
            continue
        t, j = test.traits
        if not (p < t < j and pred[t] == {p} and pred[j] == {p, t}
                and t in blocks and j in blocks and len(blocks[j]) == 1):
            continue
        again = blocks[j][0]
        first = blocks[t]
        if not (again.name == "term" and len(again.traits) == 2 and again.args == test.args
                and first[-1] == Op(t, "term", (j,), (), None)
                and any(map(output, first)) and all(output(op) or op.pure for op in first[:-1])):
            continue
        u, skip = again.traits
        if not (j < u and u != skip and pred[u] == {j} and u in blocks):
            continue
        later = blocks[u]
        if not (len(later) > 1 and later[-1].name == "term" and len(later[-1].traits) == 1
                and all(map(output, later[:-1]))
                and all(owner.get(v, t) < t for op in later[:-1] for v in op.args if isinstance(v, int))):
            continue
        changes.append((t, u, len(later)-1))
        first[-1:-1] = [replace(op, block=t) for op in later[:-1]]
        blocks[u] = later[-1:]
    return [op for body in blocks.values() for op in body], changes


def check_trace(before, after, mapping, drop):
    """Pair the anchors, then require a bijection of their transitive SSA producers."""
    old = {op.result: op for op in before if op.result is not None}
    new = {op.result: op for op in after if op.result is not None}
    require(len(old) == sum(op.result is not None for op in before)
            and len(new) == sum(op.result is not None for op in after), "duplicate SSA")
    omitted = []
    roots = []
    for op in before:
        if op.name.startswith("dx.op.storeVertexOutput.") and op.args[1][1:] in drop:
            omitted.append(op)
        elif not op.pure:
            roots.append(op)
    kept = [op for op in after if not op.pure]
    require(len(roots) == len(kept), "changed call, memory or control count")
    todo = list(zip(roots, kept, strict=True))
    paired = {}
    while todo:
        a, b = todo.pop()
        if a.result is not None and a.result in paired:
            require(paired[a.result] == b.result, "changed SSA use")
            continue
        require((a.block, a.name, a.traits, len(a.args), a.result is None)
                == (b.block, b.name, b.traits, len(b.args), b.result is None),
                f"operation mismatch in block {a.block} ({a.name} vs {b.name})")
        if a.result is not None:
            paired[a.result] = b.result
        for x, y in zip(a.args, b.args, strict=True):
            if isinstance(x, int):
                require(x in old and y in new, "undefined SSA or changed operand kind")
                todo.append((old[x], new[y]))
            else:
                if x[0] == "slot":
                    require(isinstance(y, tuple) and y[0] == "slot" and y[1:] in mapping, "unknown new column")
                    y = ("slot", *mapping[y[1:]])
                require(x == y, f"operand mismatch in block {a.block} ({a.name})")
    require(len(paired) == len(new) and set(paired.values()) == set(new), "added, merged or unaccounted values")
    producers = set()
    while omitted:
        for x in omitted.pop().args:
            if isinstance(x, int) and x not in paired and x not in producers:
                require(x in old and old[x].pure, "removed non-arithmetic producer")
                producers.add(x)
                omitted.append(old[x])
    require(set(old) == producers | paired.keys(), "unexplained deletions")
    return Counter(old[x].name for x in producers)


def compare(before, after, expected):
    drop = dead_columns(*before)
    require(drop == expected, "unexpected unread columns")
    require(not dead_columns(*after), "unused generic columns remain")
    report = {}
    for name, a, b in zip(("ms", "ps"), before, after, strict=True):
        rows, mapping, deps = compact(a, drop)
        removed_decl = check_abi(a, b, drop)
        require(rows == b.rows and deps == b.deps, f"{name} remap, interpolation or dependency mismatch")
        x, y = a.ops, b.ops
        regions = {}
        if name == "ms":
            x, regions["before"] = export_regions(x)
            y, regions["after"] = export_regions(y)
        removed = check_trace(x, y, mapping, drop)
        require(len(a.ops) - len(b.ops) == sum(removed.values()) + (len(drop) if name == "ms" else 0),
                "unexpected instruction count")
        report[name] = dict(ops_before=len(a.ops), ops_after=len(b.ops), pure_producers_removed=dict(removed),
                            omitted_prototype=removed_decl, merged_regions=regions)
    return dict(removed=sorted(drop), mesh_output_bytes_before=512 * sum(e.width for e in before[0].rows),
                mesh_output_bytes_after=512 * sum(e.width for e in after[0].rows), **report)


def audit(path):
    reports = {}
    inputs, discards = {}, {}
    for stem, expected in EXPECTED.items():
        for variant in ("plain", "quad"):
            name = f"{stem}.{variant}"
            stages = []
            for arm in ("before", "after"):
                files = [path / f"{name}.{s}.{arm}.dxil" for s in ("ms", "ps")]
                if not expected and arm == "after" and all(not p.exists() for p in files):
                    break
                require(all(p.is_file() and 0 < p.stat().st_size <= MAX_BYTES for p in files), f"{name} missing {arm}")
                modules = []
                for p in files:
                    blob = p.read_bytes()
                    inputs[p.name] = sha256(blob).hexdigest()
                    modules.append(parse(blob, ".ms." in p.name))
                stages.append(modules)
                discards[name, arm] = sum(op.name == "dx.op.discard" for op in modules[1].ops)
            if not expected:
                if len(stages) == 2:
                    for s in ("ms", "ps"):
                        require(inputs[f"{name}.{s}.before.dxil"] == inputs[f"{name}.{s}.after.dxil"],
                                "changed 4d13 negative control")
                require(not dead_columns(*stages[0]), "4d13 unexpectedly pruneable")
                reports[name] = {"unchanged": True, "after_present": len(stages) == 2}
            else:
                reports[name] = compare(*stages, expected)
        for arm in ("before", "after"):
            a, b = f"{stem}.plain", f"{stem}.quad"
            if arm == "after" and not expected:
                require(reports[a]["after_present"] == reports[b]["after_present"], "partial 4d13 after")
                if not reports[a]["after_present"]:
                    continue
            require(inputs[f"{a}.ms.{arm}.dxil"] == inputs[f"{b}.ms.{arm}.dxil"], "mesh depends on quad mode")
            require(discards[b, arm] == discards[a, arm] + 1, "missing extra quad discard")
            for k in (a, b):
                reports[k]["ps_discards"] = discards[k, arm]
    return {"pairs": reports, "sha256": inputs}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    try:
        print(json.dumps(audit(parser.parse_args().folder), indent=2, sort_keys=True))
    except (ValueError, IndexError, KeyError, OSError, TypeError, struct.error) as e:
        parser.error(str(e))
