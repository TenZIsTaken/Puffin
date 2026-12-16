"""Independent receipt and final DXIL proof for pre-biased pixel offsets.

Pass the biased SDK dump and the original draw-archive reference with
shifted PS blobs. Use only trusted, private Puffin emitter outputs.

The control must still compute each packed bias from the old b0 payload.
Only raw load operands containing that bias are eligible. Replace their
proved bias subexpressions with symbolic final byte offsets, retaining the
exact literal adds, including operand order, masks and access order. In the
new program the matching values must come from USER_ZERO-dependent suffix
lanes in dominating blocks outside natural loops. Compare the residual SSA
stream and ABI. Keep the packed word and unselected shifts unchanged.

A real draw must publish base_byte + 4*((packed >> (2*i)) & 3) for each
projected root i, with valid ownership, view-relative alignment, bounds and
no 32-bit overflow. These host requirements, operation counts at runtime,
physical registers, driver correctness and performance cannot be proven
from shader binaries alone.
"""
import argparse
from collections import Counter
from dataclasses import replace
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import require
import translation_mesh_projection as model
from translation_mesh_projection import literal
import translation_draw_packet as packet
import translation_pixel_projection as fed
from translation_pixel_projection import CB, RAW, num


def receipt(log):
    require("fed projection pairs=" not in log and "projected " not in log, "mixed projection variants")
    rows = []
    for line in log.splitlines():
        if line.startswith("biased projection "):
            line = "fed " + line.removeprefix("biased ")
        elif line.startswith("biased "):
            line = "projected " + line.removeprefix("biased ")
        rows.append(line)
    return fed.receipt("\n".join(rows))


def marker(reg):
    return "biased-byte", reg


def control(trace, plan):
    # The original verifier proves the entire singleton root, exact shift
    # graph for register k, packed extraction identity and logical end.
    extent = fed.original(trace, plan)
    private = set()
    shared, consumers = {}, Counter()
    for site, op in list(trace.change.items()):
        reg = op.args[1][1]
        address = op.args[2]
        node = trace.defs[address]
        if node.name == "binary" and node.traits == (0,):
            x, y = node.args
            if isinstance(x, int):
                base, args = x, (marker(reg), y)
            else:
                base, args = y, (x, marker(reg))
            require(shared.setdefault(address, reg) == reg, "incompatible sharing")
            consumers[address] += 1
            trace.change[address] = replace(node, args=args)
        else:
            base = address
            trace.change[site] = replace(op, args=(*op.args[:2], marker(reg), *op.args[3:]))
        private.add(base)
        helper = trace.defs[base].args[0]
        if trace.defs[helper].name == "binary":
            private.add(helper)
    require(all(len(trace.users[v]) == n for v, n in consumers.items()), "displacement add escaped")
    trace.omit.update(private)
    return extent, len(private)


def cfg(ops):
    blocks = {o.block: [] for o in ops}
    edges = {o.block: o.traits for o in ops if o.name == "term"}
    require(blocks.keys() == edges.keys(), "missing block end")
    return model.wave.Graph(blocks, edges, {}).regions()[:2]


def suffix(trace, plan):
    rows = trace.users[trace.cb]
    boot = [o for o in rows if o.name == CB and literal(o.args[2]) is not None]
    require(len(boot) == 1 and len(trace.users[boot[0].result]) == 1, "ambiguous bootstrap")
    zero = trace.users[boot[0].result][0].result
    order = {op.result: j for j, op in enumerate(trace.ops) if op.result is not None}
    dom, loops = cfg(trace.ops)

    def dominates(v, target):
        src = trace.defs[v]
        return (order[v] < order[target.result] if src.block == target.block
                else src.block in dom[target.block])

    fields, locations, fetched = {}, set(), set()
    for op in rows:
        require(op.name == CB and op.args[:2] == (num(59), trace.cb), "bad b0 use")
        add = trace.defs.get(op.args[2])
        if not add or add.name != "binary" or add.traits != (0,):
            continue
        row = literal(add.args[0])
        if row is None or 4*row < plan.suffix:
            continue
        require(4*row < plan.width and op.block == add.block and not loops[op.block]
                and (op.block, row) not in fetched and add.args[1:] == (zero,)
                and trace.users[add.result] == [op] and trace.users[op.result]
                and dominates(zero, add) and dominates(trace.cb, op) and dominates(add.result, op),
                "unproved, non-dominating, duplicated or loop-local row")
        fetched.add((op.block, row))
        trace.omit.update((op.result, add.result))
        for ex in trace.users[op.result]:
            require(ex.name == "extract" and ex.args == (op.result,) and ex.block == op.block
                    and ex.traits in ((0,), (1,), (2,), (3,)) and ex.result is not None
                    and dominates(op.result, ex), "unexpected suffix extraction")
            i = row*4 + ex.traits[0] - plan.suffix
            require(0 <= i < len(plan.raw) and (op.block, i) not in locations
                    and trace.users[ex.result] and all(dominates(ex.result, u) for u in trace.users[ex.result]),
                    "padding, repeated field, dead offset or non-dominating extraction")
            trace.omit.add(ex.result)
            locations.add((op.block, i))
            fields[ex.result] = plan.raw[i][0]
    require(set(fields.values()) == plan.regs and len(fetched) <= 32, "bad suffix coverage")
    ann = trace.defs[trace.cb]
    code, source, (tag, ty, (kind, _)) = ann.args
    trace.change[trace.cb] = replace(ann, args=(code, source, (tag, ty, (kind, num(4*plan.suffix)))))
    return fields, len(fetched)


def candidate(trace, plan):
    heap = fed.heap_handle(trace, plan)
    fields, rows = suffix(trace, plan)
    seen = set()
    for op in trace.users[heap]:
        require(op.name.startswith(RAW) and op.args[1] == heap, "projected heap escaped")
        at = op.args[2]
        if at in fields:
            word = at
            at = marker(fields[word])
        else:
            add = trace.defs.get(at)
            require(add and add.name == "binary" and add.traits == (0,), "unknown applied offset")
            x, y = add.args
            word, k = (x, y) if x in fields else (y, x)
            require(word in fields and literal(k) is not None, "expected exactly one field plus literal")
            args = tuple(marker(fields[word]) if a == word else a for a in add.args)
            trace.change[at] = replace(add, args=args)
        trace.tag(op, fields[word], at)
        seen.add(word)
    require(seen == fields.keys(), "unmatched suffix uses")
    return rows, len(fields)


def compare(left, right, layout, plan):
    require(plan.suffix == plan.offset + layout.width, "wrong suffix")
    packet.trace(left, layout, plan.offset)
    a, b = fed.Trace(left, plan.suffix), fed.Trace(right, plan.width)
    require(a.decls == b.decls, "changed call shapes")
    bounds, removed = control(a, plan)
    rows, fields = candidate(b, plan)
    old, new = a.residual(), b.residual()
    packet.trace(new, layout, plan.offset)
    require(len(old) == len(new), "unmodeled instruction count")
    for i, (x, y) in enumerate(zip(model.normalized(old), model.normalized(new), strict=True)):
        require(x == y, f"unexpected residual operation at {i}")
    loads = sum(op.name.startswith(RAW) for op in a.change.values())
    return dict(raw_loads=loads, roots=len(bounds), required_unbiased_end=bounds,
                removed_bias_ops=removed, added_b0_rows=rows, added_fields=fields)


def check_pair(dynamic, biased, layout, plan):
    before, after = [dx.container(x, False) for x in (dynamic, biased)]
    before[b"PSV0"] = fed.strip_psv(before[b"PSV0"], plan.regs)
    require(all(before[k] == after[k] for k in before if k != b"DXIL"),
            "unmodeled DXBC signature, PSV or feature change")
    a, b = [dx.parse(data, False) for data in (dynamic, biased)]
    require(a.rows == b.rows and a.accesses == b.accesses and a.deps == b.deps,
            "changed signature or dependency")
    fed.check_abi(a, b, plan)
    counts = compare(a.ops, b.ops, layout, plan)
    return dict(**counts, dynamic_sha256=sha256(dynamic).hexdigest(), biased_sha256=sha256(biased).hexdigest(),
                before=dict(ops=len(a.ops), **model.pressure(a.ops)),
                after=dict(ops=len(b.ops), **model.pressure(b.ops)))


def audit(folder, reference):
    def read(path):
        require(0 < path.stat().st_size <= dx.MAX_BYTES, "bad shader or receipt size")
        return path.read_bytes()
    log, control_log = [read(path.with_name(path.name+".log")) for path in (folder, reference)]
    plans, skipped = receipt(log.decode("utf8"))
    prior, _ = packet.receipt(control_log.decode("utf8"))
    require(plans.keys() | skipped.keys() == prior.keys(), "different pair inventory")
    require(all((reason == "skipped") == ("vs" in prior[key]) for key, reason in skipped.items()),
            "wrong non-mesh skips")
    accepted, files = [], set()
    for key, spec in plans.items():
        slots = prior[key]
        require("ms" in slots and slots["ms"].width == spec.offset
                and spec.offset + slots["ps"].width == spec.suffix, "invalid pair layout")
        stem = key.replace("+", ".") + f".{spec.offset}"
        names = [f"{stem}.{arm}.dxil" for arm in ("dynamic", "biased")]
        files.update(names)
        dynamic, biased = (read(folder / name) for name in names)
        require(dynamic == read(reference / f"{stem}.shifted.dxil"), "dynamic bytes differ")
        result = check_pair(dynamic, biased, slots["ps"], spec)
        accepted.append(dict(**result, offset=spec.offset, suffix=spec.suffix, width=spec.width,
                             heap=spec.heap, max_bytes=dict(spec.raw)))
    require(files == {f.name for f in folder.glob("*.dxil")}, "unexpected shader inventory")
    return dict(receipt_sha256=sha256(log).hexdigest(), reference_receipt_sha256=sha256(control_log).hexdigest(),
                other=Counter(skipped.values()), pairs=accepted)

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("reference", type=Path)
    args = parser.parse_args()
    print(json.dumps(audit(args.folder, args.reference), indent=2))
