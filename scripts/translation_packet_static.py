"""Prove the exact fixed-row rewrite in a trusted archived_fixed_packets dump.

Pass the new SDK dump folder followed by a previously verified dynamic
archived_relocate_pixel folder. Both logs are adjacent to their folders
(<name>.log). Run only on private trusted outputs of Puffin's emitter.
The shifted PS and MS controls must match the prior files byte for byte.

The sole allowed change is substituting b0 row literals for k + USER_ZERO
and dropping their exclusive address helpers. The check assumes every
record actually contains a zero at both named locations. Static dependents
and SSA liveness do not establish runtime costs, driver freshness, actual
descriptor contents, D3D12 pipeline compatibility or visual equivalence.
"""
import argparse
from collections import defaultdict, deque
from dataclasses import replace
from hashlib import sha256
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_draw_packet as packet
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import require
import translation_mesh_projection as model
from translation_mesh_projection import literal


def receipt(log):
    pair = r"([0-9a-f]{16}\+[0-9a-f]{16})"
    segments = defaultdict(dict)
    states, results = {}, {}
    require("test result: ok. 1 passed; 0 failed;" in log, "need a successful SDK test")
    summaries = []
    for line in log.splitlines():
        if line.startswith("segment "):
            m = re.fullmatch(r"segment " + pair + r" (ms|ps) mask=([0-9a-f]{16}) zero=(\d+)", line)
            require(m and m[2] not in segments[m[1]], "duplicate or invalid segment")
            segments[m[1]][m[2]] = packet.Layout(int(m[3], 16), int(m[4]))
        elif line.startswith("fixed eligibility "):
            m = re.fullmatch(r"fixed eligibility " + pair + r" ms=(true|false) ps=(true|false)", line)
            require(m and m[1] not in states, "duplicate eligibility")
            states[m[1]] = m[2] == m[3] == "true"
        elif line.startswith("fixed records "):
            m = re.fullmatch(r"fixed records checked=(\d+) accepted=(\d+) skipped_linked=(\d+) skipped_vs=(\d+)", line)
            require(m, "invalid summary")
            summaries.append(tuple(map(int, m.groups())))
        elif line.startswith(("fixed ", "declined ")):
            m = re.fullmatch(r"(?:fixed|declined) " + pair + r" offset=(\d+) width=(\d+)", line)
            require(m and m[1] not in results and states.get(m[1]) == line.startswith("fixed "),
                    "unexpected pair or stage selection")
            results[m[1]] = int(m[2]), int(m[3])
    require(segments and results.keys() == states.keys()
            and segments.keys() == {k for k, ok in states.items() if ok}
            and len(summaries) == 1 and summaries[0][:2] == (len(results), len(segments)),
            "incomplete eligibility or output inventory")
    for key, slots in segments.items():
        require(set(slots) == {"ms", "ps"}
                and (slots["ms"].width, slots["ps"].width) == results[key]
                and sum(results[key]) <= 64, "invalid b0 segment sizes")
    checked, accepted, linked, vs = summaries[0]
    return segments, dict(declined=checked-accepted, skipped_linked=linked, skipped_vs=vs)


def reachable(users, zero):
    """Static transitive SSA dependents, including phi inputs, no control edges."""
    work, seen = deque([zero]), {zero}
    reads = heaps = 0
    while work:
        for op in users[work.popleft()]:
            if op.result is None or op.result in seen:
                continue
            seen.add(op.result)
            work.append(op.result)
            heaps += op.name == "dx.op.createHandleFromHeap"
            reads += op.name.startswith(("dx.op.rawBufferLoad.", "dx.op.bufferLoad.",
                                         "dx.op.textureLoad.", "dx.op.sample", "dx.op.textureGather",
                                         "dx.op.getDimensions"))
    return {"transitive_non_cb_reads_queries": reads, "transitive_heap_handles": heaps}


def expected(ops, layout, offset):
    # Independently establish row bounds, populated lanes, the one direct
    # zero and the complete shape and users of every annotation and row.
    _, stats = packet.trace(ops, layout, offset)
    defs = {op.result: op for op in ops if op.result is not None}
    users = defaultdict(list)
    for op in ops:
        for x in op.args:
            if isinstance(x, int):
                users[x].append(op)
    cb = model.annotated(defs, (0, 0, 0, 2), (13, 4 * (offset + layout.width)))
    direct = [o for o in users[cb] if literal(o.args[2]) is not None]
    require(len(direct) == 1 and len(users[direct[0].result]) == 1, "bad bootstrap use")
    load = direct[0]
    zero = users[load.result][0].result
    omit, edits, private = {load.result, zero}, {}, []
    for op in users[cb]:
        if op == load:
            continue
        index = op.args[2]
        if index == zero:
            k = 0
            private.append(op.result)
        else:
            add = defs[index]
            require(add.args[1] == zero and users[index] == [op], "shared or unrelated address")
            k = literal(add.args[0])
            private.append(index)
            omit.add(index)
        # signed-VBR integer payload. Retain the original i32 type.
        code, handle, _ = op.args
        literal_row = (*code[:2], (2*k,))
        edits[op.result] = replace(op, args=(code, handle, literal_row))
    require(0 < len(edits) <= 16 and len(private) == len(users[zero])
            and all(op.result in private for op in users[zero]), "USER_ZERO escaped into data or control")
    require(len(omit) == stats["row_adds"]+2, "unaccounted address expression")
    residual = [edits.get(op.result, op) for op in ops if op.result not in omit]
    return residual, dict(changed_rows=len(edits), removed_ops=len(omit),
                          removed_row_adds=stats["row_adds"], **reachable(users, zero))


def compare(dynamic, fixed, layout, offset):
    residual, counts = expected(dynamic, layout, offset)
    require(len(residual) == len(fixed), "unmodeled operation count")
    for n, (a, b) in enumerate(zip(model.normalized(residual), model.normalized(fixed), strict=True)):
        require(a == b, f"unexpected residual operation at {n}")
    return counts


def compare_stage(dynamic, fixed, mesh, layout, offset):
    def other_parts(blob):
        return {tag: body for tag, body in dx.container(blob, mesh).items() if tag != b"DXIL"}
    require(other_parts(dynamic) == other_parts(fixed), "changed DXBC flags, signatures or PSV")
    a, b = (dx.parse(blob, mesh) for blob in (dynamic, fixed))
    packet.prefix_decl(a, layout.width+offset)
    packet.prefix_decl(b, layout.width+offset)
    require(a.abi == b.abi and a.rows == b.rows and a.accesses == b.accesses and a.deps == b.deps,
            "changed resource, stage declaration, signature or dependency")
    counts = compare(a.ops, b.ops, layout, offset)
    return dict(**counts, before=model.pressure(a.ops), after=model.pressure(b.ops),
                dynamic_sha256=sha256(dynamic).hexdigest(), fixed_sha256=sha256(fixed).hexdigest())


def audit(folder, reference):
    def read(path):
        require(0 < path.stat().st_size <= dx.MAX_BYTES, "invalid shader or receipt extent")
        return path.read_bytes()

    log = read(folder.with_name(folder.name+".log"))
    control = read(reference.with_name(reference.name+".log"))
    slots, stats = receipt(log.decode("utf8"))
    prior, _ = packet.receipt(control.decode("utf8"))
    files, pairs = set(), []
    for key, stages in slots.items():
        require(stages == prior.get(key), "unverified control layout")
        width = stages["ms"].width
        stem = key.replace("+", ".") + f".{width}"
        result = {"prefix_words": width, "pixel_words": stages["ps"].width}
        for stage, base, offset in [("ms", "ms", 0), ("ps", "shifted", width)]:
            names = [f"{stem}.{stage}.{label}.dxil" for label in ("dynamic", "fixed")]
            files.update(names)
            dynamic, fixed = (read(folder / name) for name in names)
            require(dynamic == read(reference / f"{stem}.{base}.dxil"), "dynamic control bytes differ")
            result[stage] = compare_stage(dynamic, fixed, stage == "ms", stages[stage], offset)
        pairs.append(result)
    require(files == {f.name for f in folder.glob("*.dxil")}, "unexpected dump inventory")
    return dict(receipt_sha256=sha256(log).hexdigest(), reference_receipt_sha256=sha256(control).hexdigest(),
                **stats, pairs=pairs)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("reference", type=Path)
    args = parser.parse_args()
    print(json.dumps(audit(args.folder, args.reference), indent=2))
