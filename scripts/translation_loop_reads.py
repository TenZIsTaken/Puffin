"""Pressure screen for sharing immutable loads in a pinned lighting loop.

Static counterfactual only. The model keeps the control's schedule and
has no physical register, spill, runtime branch or instruction timing data.
"""
from collections import defaultdict
from hashlib import sha256
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_wave_work as wave

PIN = "23e63e3f450eae061db95aa585372fe7fa3106c6fce6d5844a61c154075d40e7"
INTEGER = re.compile(r"^(?:(?:add|or|and|shl|sub|mul|lshr) i32 |call i32 @dx.op.binary.i32\(i32 40,)")
VALUE = re.compile(r"%(\d+)")
LOAD = "call %dx.types.ResRet.f32 @dx.op.rawBufferLoad.f32("


def candidates(graph):
    dom, loops, _ = graph.regions()
    canonical, sources = {}, defaultdict(list)
    channels = defaultdict(dict)
    users = defaultdict(list)
    pos = {}
    for block, rows in graph.code.items():
        for num, (result, op, args) in enumerate(rows):
            if result is not None:
                pos[result] = (block, num)
            for a in args:
                users[a].append(result)
            if op.startswith("extractvalue %dx.types.ResRet.f32 "):
                channels[args[0]][int(op.split(", ")[-1])] = result
    choices = []
    for block, rows in graph.code.items():
        if not loops[block]:
            continue
        for i, op, args in rows:
            # Intern identical integer trees. Other inputs must be the very
            # same SSA value. Keep operand order, alignment, mask and handle.
            key = VALUE.sub(lambda m: "%" + str(canonical.get(int(m[1]), int(m[1]))), op)
            if INTEGER.match(op) and "undef" not in op:
                canonical[i] = canonical.setdefault(key, i)
            if not op.startswith(LOAD) or len(args) != 2:
                continue
            if not channels[i] or set(users[i]) != set(channels[i].values()) or max(channels[i]) > 3:
                continue
            for earlier, source in sources[key]:
                if (earlier != block and earlier in dom[block] and loops[earlier] == loops[block]
                        and channels[i].keys() <= channels[source].keys()
                        and all(pos[v][0] == earlier for v in channels[source].values())):
                    pairs = {dest: channels[source][lane] for lane, dest in channels[i].items()}
                    choices.append((i, source, pairs))
                    break
            else:
                sources[key].append((block, i))
    return choices


def trial(graph, choices):
    # Rewrite the used lanes, including uses on phi edges. Retain every
    # statement and all original dependencies except dead read/address trees.
    replace = {a: b for _, _, pairs in choices for a, b in pairs.items()}
    incoming = {edge: {replace.get(v, v) for v in vals} for edge, vals in graph.incoming.items()}
    rows, defs = {}, {}
    work = [v for vs in incoming.values() for v in vs]
    for block, code in graph.code.items():
        rows[block] = []
        for i, op, args in code:
            new = tuple(replace.get(v, v) for v in args)
            rows[block].append((i, op, new))
            if i is None:
                work.extend(new)
            else:
                defs[i] = new
    used = set()
    while work:
        v = work.pop()
        if v not in used:
            used.add(v)
            work.extend(defs[v])
    for b, code in rows.items():
        rows[b] = [r for r in code if r[0] is None or r[0] in used]
    if any(i in used for i, _, _ in choices):
        raise ValueError("incomplete removal")
    reduced = wave.Graph(rows, graph.succ, incoming)
    return dict(reads=len(choices), lanes=len(replace), operations=sum(map(len, rows.values())),
                **wave.measure(reduced))


def audit(data):
    if sha256(data).hexdigest() != PIN:
        raise ValueError("need the unmodified pilot lighting shader")
    text = wave.disassemble("dxc", data, None)
    if re.search(r"dx.op.(?:rawBufferStore|textureStore|bufferStore|atomic|barrier)", text):
        raise ValueError("mutable shader")
    g = wave.parse(text)
    options = candidates(g)
    control = trial(g, [])
    if wave.measure(g) != {k: control[k] for k in ("peak", "tail_live")}:
        raise ValueError("control liveness")
    singles = []
    accepted = []
    for item in options:
        one = trial(g, [item])
        if one["peak"] <= control["peak"] and all(y <= x for x, y in
                zip(control["tail_live"], one["tail_live"], strict=True)):
            accepted.append(item)
        singles.append(dict(read=item[0], source=item[1], **one))
    return dict(scope="static pressure only", sha256=PIN, control=control,
                all=trial(g, options), individual=singles, combined_screen=trial(g, accepted))


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: translation_loop_reads.py LIGHTING_BASE_DXIL")
    print(json.dumps(audit(Path(sys.argv[1]).read_bytes()), indent=2))
