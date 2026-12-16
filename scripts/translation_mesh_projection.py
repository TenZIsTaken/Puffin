"""Model late mesh t252 projection from private SDK-validated column fixtures.

Run python -B scripts/translation_mesh_projection.py PATH --reference REFERENCE
where PATH is the archived_column_pairs folder with sibling PATH.log containing
the actual HostShader user rows. REFERENCE contains the nine-switch packed DXIL.
Require identical ordinary and masked mesh stages before any modeling. This is
a CPU-only static model of which exact scalar reads could use root words. It
neither authorizes changing bindings nor predicts dynamic instructions, driver
registers, bandwidth or performance.

Add --projected SIBLING to check an archived_table_siblings directory and
SIBLING.log. Validate the actual plan, enlarged b0 metadata, each relocated
component and unchanged residual instructions including predicates, loops,
memory operations, wave calls and barriers. The emitted siblings are checked
against a model derived from the original binaries and HostShader rows only.
This assumes trusted SDK-validated Puffin inputs. It does not prove the host
placement contract or any particular device's optimization of b0 reads.

Projection is valid only on a successful stage_lists placement. For a table
whose final list begins at byte p, b0 currently contains p*8. An eligible
scalar at entry k reads t252 byte ((p*8 >> 5) << 2) + 4*k = p + 4*k. Require
p a multiple of four, p*8 below 2^28, k below LIST_MOST, the original clamp
inactive and the read fully inside the exact same list and bound scratch view.
Use the finalized DWORD verbatim, including inline payload, shift and null
bits. No title address or pre-placement key is a substitute. Require current
CPU ownership of that exact view. Unset roots, missing or wrong heap, placement
failure and cached own-list views without a matching mirror retain the complete
original path. Never read back write-combined memory for the shortcut.

The candidate appends a distinct validated suffix after existing indexed SRVs.
It retains b0's USER_ZERO dependency and every regular table parameter. A
sibling PSO must support unresolved binds. The separate overlay model instead
repurposes a table-base word with no other use. It needs independent host and
fallback proof. No raw fetch in a vector, dynamic access, status use or
ambiguous address qualifies. One computed t252 address disqualifies the whole
module. Costs count static sites only. The pressure
comparison includes each loop tail, tuple components and all SSA values except
resource handles. Shader pressure estimates are heuristic.
"""
import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass, replace
from hashlib import sha256
import json
from pathlib import Path
import re

import translation_mesh_link_audit as dx
from translation_mesh_link_audit import Op, require
import translation_wave_work as wave

ZERO, INDEXED = "Other(266)", "Other(268)"
LIST_MOST = 1 << 14
MS_CAP = 28
MAX_KEYS = 6
MIN_REPETITIONS = 3
MIN_SITES = 8
MAX_READS = 128


def padded(n):
    return (n + 3) & ~3


@dataclass(frozen=True)
class Layout:
    root: int
    width: int
    indexed: int
    users: tuple

    def __post_init__(self):
        require(1 <= len(self.users) <= self.width < self.root <= MS_CAP
                and padded(len(self.users)) == self.width, "invalid dense width or stage cost")
        require(0 < self.indexed < len(self.users)
                and all(i == pos and 0 <= slot < 256 and 0 <= word < 1 << 32
                        and (kind == INDEXED) == (pos >= len(self.users) - self.indexed)
                        for pos, (i, slot, kind, word) in enumerate(self.users)), "invalid indexed suffix")
        zeros = [(slot, word) for _, slot, kind, word in self.users if kind == ZERO]
        tables = [(slot, d) for _, slot, kind, d in self.users if kind == "Table"]
        require(zeros == [(0, 0)] and len(tables) == len(set(tables))
                and all(d == 0 for _, d in tables), "ambiguous source words")
        registers = [d for _, _, kind, d in self.users if kind == INDEXED]
        require(all(d < 512 and d >> 8 == registers[0] >> 8 for d in registers)
                and all(a < b for a, b in zip(registers, registers[1:])), "bad SRV register order")

    @property
    def zero(self):
        return next(i for i, _, k, _ in self.users if k == ZERO)

    def cost(self, count):
        return self.root + padded(len(self.users) + count) - self.width


def layouts(log):
    headers, users = {}, defaultdict(list)
    require("test result: ok. 1 passed; 0 failed;" in log, "expected successful single test")
    for line in log.splitlines():
        if line.startswith("layout "):
            m = re.fullmatch(r"layout ([0-9a-f]{16}) root=(\d+) width=(\d+) indexed=(\d+)", line)
            require(m and m[1] not in headers, "ambiguous layout")
            headers[m[1]] = tuple(map(int, m.groups()[1:]))
        elif line.startswith("row "):
            m = re.fullmatch(r"row ([0-9a-f]{16}) index=(\d+) slot=(\d+) root=(\S+) dword=(\d+)", line)
            require(m, "unknown row syntax")
            users[m[1]].append((int(m[2]), int(m[3]), m[4], int(m[5])))
    require(headers.keys() == users.keys() == dx.EXPECTED.keys(), "missing or unknown study inputs")
    return {key: Layout(*header, tuple(users[key])) for key, header in headers.items()}


def placed(offset, index, limit, length, mirror):
    """Independent preconditions on the final CPU-side copy of this exact list."""
    require(mirror is not None and 0 <= index < length <= LIST_MOST and len(mirror) == length,
            "missing, stale or short mirror")
    require(0 <= offset < 1 << 25 and offset % 4 == 0 and offset + 4*length <= limit,
            "invalid placement")
    byte = ((offset*8 >> 5) << 2) + index*4
    require(byte == offset + index*4 and byte < 0x7fffffc0
            and 0 <= mirror[index] < 1 << 32, "wrapped, clamped or non-DWORD access")
    return mirror[index]


def literal(value):
    return dx.integer(value) if isinstance(value, tuple) and value[0] == 4 else None


def words(value):
    return tuple(map(dx.integer, value[2])) if isinstance(value, tuple) and value[0] == 7 else ()


def annotated(nodes, bind, props):
    """Require one uniform, directly bound SRV or CBV and its exact annotation."""
    found, covering = [], []
    for v, op in nodes.items():
        if op.name == "dx.op.createHandleFromBinding":
            lo, hi, space, kind = words(op.args[1])
            if lo <= bind[0] <= hi and (space, kind) == bind[2:]:
                covering.append(v)
        if op.name != "dx.op.annotateHandle" or len(op.args) != 3 or words(op.args[2]) != props:
            continue
        raw = nodes.get(op.args[1])
        if (literal(op.args[0]) == 216 and raw and op.block == raw.block == 0
                and raw.name == "dx.op.createHandleFromBinding"
                and len(raw.args) == 4 and literal(raw.args[0]) == 217 and words(raw.args[1]) == bind
                and literal(raw.args[2]) == bind[0] and literal(raw.args[3]) == 0):
            found.append(v)
    require(len(found) == 1 and covering == [nodes[found[0]].args[1]], "missing or ambiguous annotation")
    return found[0]


@dataclass(frozen=True)
class Site:
    load: Op
    extract: Op
    helpers: tuple
    base: int
    key: tuple


class Scan:
    def __init__(self, ops, layout):
        self.ops = ops
        self.layout = layout
        self.nodes = {o.result: o for o in ops if o.result is not None}
        self.users = defaultdict(list)
        for o in ops:
            for x in o.args:
                if isinstance(x, int):
                    self.users[x].append(o)
        self.cb = annotated(self.nodes, (0, 0, 0, 2), (13, layout.width * 4))
        self.table = annotated(self.nodes, (252, 252, 1, 0), (11, 0))
        require(all(self.users[self.nodes[h].args[1]] == [self.nodes[h]] for h in (self.cb, self.table)),
                "escaped binding")
        zeros = [v for v in self.nodes if self.cb_index(v, direct=True) == layout.zero]
        require(len(zeros) == 1, "ambiguous USER_ZERO")
        self.zero, = zeros
        self.cb_call = self.nodes[self.nodes[self.zero].args[0]]
        for row in self.users[self.cb]:
            require(row.name == self.cb_call.name and row.block == 0 and row.traits == self.cb_call.traits
                    and row.args[:2] == self.cb_call.args[:2] and self.users[row.result],
                    "unexpected b0 consumer")
            for ex in self.users[row.result]:
                idx = self.cb_index(ex.result, direct=ex.result == self.zero)
                require(idx is not None and idx < len(layout.users), "unsupported b0 address or use")
        self.sites = defaultdict(list)
        self.excluded = Counter()
        self.raw = 0
        positions = {o.result: i for i, o in enumerate(ops) if o.result is not None}
        for o in self.users[self.table]:
            require(o.name == "dx.op.rawBufferLoad.i32" and len(o.args) == 6 and o.args[1] == self.table
                    and literal(o.args[0]) == 139, "unexpected use of t252")
            self.raw += 1
            mask = literal(o.args[4])
            uses = self.users[o.result]
            if (literal(o.args[5]) != 4 or o.args[3] != (3, o.args[0][1], ())
                    or mask not in (1, 3, 7, 15) or not uses
                    or any(u.name != "extract" or u.args != (o.result,)
                           or u.traits not in [(lane,) for lane in range(mask.bit_count())]
                           for u in uses)):
                self.excluded["unexpected_usage"] += 1
                continue
            proof = self.address(o)
            if proof is None or proof[2][1] + mask.bit_count() > LIST_MOST:
                self.excluded["unproven"] += 1
            elif mask != 1:
                self.excluded["non_scalar"] += 1
            elif (len(uses) != 1 or uses[0].block != o.block or not self.users[uses[0].result]
                    or positions[uses[0].result] != positions[o.result] + 1):
                self.excluded["unexpected_usage"] += 1
            else:
                site = Site(o, uses[0], *proof)
                self.sites[site.key].append(site)
        self.eligible = self.raw <= MAX_READS and not set(self.excluded) - {"non_scalar"}

    def cb_index(self, x, direct=False):
        ex = self.nodes.get(x)
        if (not ex or ex.name != "extract" or len(ex.args) != 1 or ex.block != 0
                or ex.traits not in ((0,), (1,), (2,), (3,))):
            return None
        cb = self.nodes.get(ex.args[0])
        if not cb or cb.name != "dx.op.cbufferLoadLegacy.i32" or cb.block != 0 or len(cb.args) != 3:
            return None
        code, handle, row = cb.args
        if literal(code) != 59 or handle != self.cb:
            return None
        if direct:
            r = literal(row)
        elif row == self.zero:
            r = 0
        else:
            add = self.nodes.get(row)
            if not add or add.name != "binary" or add.traits != (0,) or add.args[1] != self.zero:
                return None
            r = literal(add.args[0])
        if r is not None and 0 <= r < self.layout.width//4:
            return 4*r + ex.traits[0]
        return None

    def address(self, raw):
        a = self.nodes.get(raw.args[2])
        helpers = []
        offset = 0
        if a and a.name == "binary" and a.traits == (0,):
            offset = literal(a.args[1])
            if offset is None or not 0 < offset < 4*LIST_MOST or offset % 4:
                return None
            helpers.append(a.result)
            a = self.nodes.get(a.args[0])
        if not a or a.name != "binary" or a.traits != (7,) or literal(a.args[1]) != 2:
            return None
        b = self.nodes.get(a.args[0])
        if not b or b.name != "binary" or b.traits != (8,) or literal(b.args[1]) != 5:
            return None
        base = b.args[0]
        source = self.cb_index(base)
        if source is None or source >= len(self.layout.users):
            return None
        _, slot, kind, word = self.layout.users[source]
        if kind != "Table" or word != 0:
            return None
        return (*helpers, a.result, b.result), base, (slot, offset//4)


def pressure(ops):
    # Phi operands belong on incoming edges, never at the header.
    code, succ, incoming = {}, {}, defaultdict(list)
    for op in ops:
        b = op.block
        args = [v for v in op.args if isinstance(v, int)]
        name = op.name
        if name.startswith(("dx.op.annotateHandle", "dx.op.createHandle")):
            name = "call %dx.types.Handle "
        elif name == "extract":
            name = "extractvalue "
        elif name == "term":
            succ[b] = op.traits
        elif name == "phi":
            for v, p in zip(op.args, op.traits[1:], strict=True):
                if isinstance(v, int):
                    incoming[p, b].append(v)
            args = []
        code.setdefault(b, []).append((op.result, name, args))
    return wave.measure(wave.Graph(code, succ, incoming))


def deletions(scan, selected):
    """Only remove an exact helper when its last use is deleted."""
    removed = set()
    counts = Counter({x: len(uses) for x, uses in scan.users.items()})
    for site in selected:
        removed.update([site.load.result, site.extract.result])
        for v in site.helpers:
            require(counts[v] > 0, "duplicate deletion")
            counts[v] -= 1
            if counts[v]:
                break
            removed.add(v)
    return removed


def sole_base(scan, key):
    selected = scan.sites[key]
    bases = {s.base for s in selected}
    if len(bases) != 1:
        return False
    source, = bases
    # No second b0 extraction of the same physical component may escape.
    index = scan.cb_index(source)
    if any(v != source and scan.cb_index(v) == index for v in scan.nodes):
        return False
    removed = deletions(scan, selected)
    return all(o.result in removed for o in scan.users[source])


def rewrite(scan, keys, mode):
    """Model the data flow only. No assembly, cache entry or device code output."""
    require(scan.eligible and 0 < len(keys) <= MAX_KEYS and len(keys) == len(set(keys))
            and all(k in scan.sites for k in keys), "unproved projection")
    candidate = {site.load.result: (j, site)
                 for j, key in enumerate(keys) for site in scan.sites[key]}
    removed = deletions(scan, [site for _, site in candidate.values()])
    # Model one b0 row access per site or one shared at entry per distinct row.
    # Keep the ID of each extracted scalar where possible. Nothing is hoisted
    # over a convergence point in site mode.
    insert = defaultdict(list)
    aliases = {}
    rows = {}
    extracts = {}
    next_id = max(scan.nodes)
    count = 0

    def gen(at, name, traits, args):
        nonlocal next_id
        next_id += 1
        insert[at.result].append(Op(at.block, name, traits, args, next_id))
        return next_id

    zero_idx = scan.ops.index(scan.nodes[scan.zero])
    first = scan.ops[zero_idx + 1]
    require(first.block == 0 and first.result is not None, "unexpected entry")
    for j, s in candidate.values():
        if mode == "overlay":
            require(len(keys) == 1 and sole_base(scan, s.key), "unsafe overlay")
            aliases[s.extract.result] = s.base
            continue
        require(mode in ("entry", "site"), "unknown model")
        at = first if mode == "entry" else s.load
        row, lane = divmod(len(scan.layout.users) + j, 4)
        loc = (at.result, row)
        if loc not in rows:
            constant = (4, scan.cb_call.args[0][1], (row * 2,))
            dyn = gen(at, "binary", (0,), (constant, scan.zero))
            rows[loc] = gen(at, scan.cb_call.name, scan.cb_call.traits, (*scan.cb_call.args[:2], dyn))
            count += 1
        if (*loc, lane) not in extracts:
            extracts[(*loc, lane)] = gen(at, "extract", (lane,), (rows[loc],))
        aliases[s.extract.result] = extracts[(*loc, lane)]
    result = []
    for op in scan.ops:
        result.extend(insert.get(op.result, ()))
        if op.result not in removed:
            result.append(replace(op, args=tuple(aliases.get(v, v) for v in op.args)))
    require(not any(v in removed for op in result for v in op.args), "orphaned value")
    return result, len(candidate), count, len(removed) - 2 * len(candidate)


def screen(baseline, proposed, raw, added_cb, cost, reduction):
    reasons = []
    if raw < MIN_SITES:
        reasons.append("few_sites")
    if added_cb > raw or reduction <= 0:
        reasons.append("instruction_cost")
    if cost > MS_CAP:
        reasons.append("root_budget")
    if proposed["peak"] > baseline["peak"]:
        reasons.append("peak")
    if any(v > old for v, old in zip(proposed["tail_live"], baseline["tail_live"], strict=True)):
        reasons.append("loop_tail")
    return reasons


def model(scan):
    initial = pressure(scan.ops)
    plan = sorted((k for k, v in scan.sites.items() if len(v) >= MIN_REPETITIONS),
                  key=lambda k: (-len(scan.sites[k]), k))[:MAX_KEYS]
    trials = []

    def attempt(keys, mode):
        ops, raw, cb, helpers = rewrite(scan, keys, mode)
        cost = scan.layout.cost(len(keys) if mode != "overlay" else 0)
        delta = len(scan.ops) - len(ops)
        proposed = pressure(ops)
        refused = screen(initial, proposed, raw, cb, cost, delta)
        trials.append(dict(mode=mode, slot_entries=keys, projected_sites=raw, added_cb_loads=cb,
                           remaining_t252=scan.raw-raw, root_dwords=cost,
                           removed_helpers=helpers, static_ops_removed=delta, **proposed, refused=refused))
        return not refused

    if plan and scan.eligible:
        attempt(plan, "entry")
        for count in reversed(range(1, len(plan)+1)):
            if attempt(plan[:count], "site"):
                break
        for k in plan:
            if sole_base(scan, k):
                attempt([k], "overlay")
    return dict(ops=len(scan.ops), t252=scan.raw, root_dwords=scan.layout.root,
                b0_dwords=scan.layout.width, indexed=scan.layout.indexed, **initial,
                excluded=dict(scan.excluded), scalar_sites=sum(map(len, scan.sites.values())),
                distinct_scalar_keys=len(scan.sites), address_screen=scan.eligible, trials=trials)


def width_abi(shader, width):
    """Erase exactly one validated b0 size in the declarations and metadata."""
    sfi, fixed, (named, props), decl, types, signature = shader.abi
    srvs, uavs, cbvs, samplers = named["dx.resources"]
    b0, *rest = cbvs
    name, ptr, label, space, reg, count, size, extra = b0
    require((literal(name), ptr[0], ptr[2], label, literal(space), literal(reg), literal(count),
             literal(size), extra) == (0, 3, (), "", 0, 0, 1, width*4, None), "b0 resource declaration")
    positions = [i for i, row in enumerate(types) if row[0] not in (1, 19)]
    p = ptr[1]
    require(2 <= p < len(positions) and types[positions[p]] == (8, (p-1, 0))
            and types[positions[p-1]] == (20, (0, p-2))
            and types[positions[p-1]-1] == (19, tuple(b"UserData")), "unexpected b0 pointer or type")
    tag, (arr, scalar) = types[positions[p-2]]
    require(tag == 11 and arr == width and scalar == size[1]
            and types[positions[scalar]] == (7, (32,)), "unexpected b0 array")
    # Type references exclude pointer address spaces, bit widths, flags
    # and array lengths, which can numerically coincide with the type ID.
    def refs(kind, args):
        if kind == 8:
            return args[:1]
        if kind in (11, 12, 18, 20, 21):
            return args[1:]
        require(kind in (1, 2, 3, 4, 7, 10, 13, 16, 19), "unknown type reference")
        return ()
    require([i for i, row in enumerate(types) if p-2 in refs(*row)]
            == [positions[p-1]], "b0 array alias")
    types = types.copy()
    types[positions[p-2]] = (11, ("b0-width", scalar))
    b0 = (*b0[:6], (*size[:2], "b0-bytes"), extra)
    named = {**named, "dx.resources": (srvs, uavs, (b0, *rest), samplers)}
    return (sfi, fixed, (named, props), decl, types, signature)


def normalized(ops):
    ids = {op.result: i for i, op in enumerate(ops) if op.result is not None}
    require(len(ids) == sum(o.result is not None for o in ops), "duplicate SSA result")
    for op in ops:
        args = tuple(ids[v] if isinstance(v, int) else v for v in op.args)
        yield op.block, op.name, op.traits, args, op.result is not None


def compare_ops(scan, keys, width, emitted):
    """Preserve all operands, controls and ordered effects, including other handles."""
    expected, raw, _, _ = rewrite(scan, keys, "site")
    require(width == padded(len(scan.layout.users) + len(keys)), "wrong physical width")
    annotation = scan.nodes[scan.cb]
    code, handle, props = annotation.args
    kind, old = props[2]
    require(literal(old) == 4 * scan.layout.width, "wrong original b0 annotation")
    updated = (*props[:2], (kind, (*old[:2], (width*8,))))
    new = replace(annotation, args=(code, handle, updated))
    expected[expected.index(annotation)] = new
    require(len(expected) == len(emitted), "unmodeled operation count")
    for i, (a, b) in enumerate(zip(normalized(expected), normalized(emitted), strict=True)):
        require(a == b, f"unmodeled residual operation at {i}")
    return raw


def verify_sibling(base, scan, projected, keys, width):
    ms = dx.parse(projected, True)
    require(ms.rows == base.rows and ms.accesses == base.accesses and ms.deps == base.deps,
            "changed signatures, stores or view dependencies")
    require(width_abi(base, scan.layout.width) == width_abi(ms, width), "unrelated ABI change")
    raw = compare_ops(scan, keys, width, ms.ops)
    current = pressure(ms.ops)
    cost = scan.layout.cost(len(keys))
    require(not screen(pressure(base.ops), current, raw, raw, cost, len(base.ops)-len(ms.ops)),
            "unprofitable emitted shader")
    return {"sha256": sha256(projected).hexdigest(), "b0_dwords": width,
            "removed_t252": raw, "added_cb_loads": raw, "ops": len(ms.ops), "root_dwords": cost,
            "slot_entries": keys, **current}


def sibling_status(log):
    require("test result: ok. 1 passed; 0 failed;" in log, "expected successful sibling SDK test")
    status = {}
    for row in log.splitlines():
        if row.startswith("sibling "):
            m = re.fullmatch(r"sibling ([0-9a-f]{16}) width=(\d+) entries=(\[.*\])", row)
            require(m and m[1] not in status, "invalid or duplicate sibling header")
            pairs = [(int(a), int(b)) for a, b in re.findall(r"\((\d+), (\d+)\)", m[3])]
            require(str(pairs) == m[3] and 0 < len(pairs) == len(set(pairs)) <= MAX_KEYS
                    and all(0 <= slot < 256 and 0 <= entry < LIST_MOST for slot, entry in pairs),
                    "invalid projected keys")
            status[m[1]] = (pairs, int(m[2]))
        elif row.startswith("declined "):
            m = re.fullmatch(r"declined ([0-9a-f]{16})", row)
            require(m and m[1] not in status, "invalid or duplicate refusal")
            status[m[1]] = None
    require(status.keys() == dx.EXPECTED.keys(), "missing or unexpected projected inputs")
    return status


def analyze(folder, reference, projected=None, sibling_log=None):
    log = folder.with_name(folder.name + ".log").read_bytes()
    result = {}
    report = {"layout_log_sha256": sha256(log).hexdigest(), "mesh": result}
    if projected:
        receipt = (sibling_log or projected.with_name(projected.name + ".log")).read_bytes()
        status = sibling_status(receipt.decode("utf8"))
        report["sibling_log_sha256"] = sha256(receipt).hexdigest()
        expected = {f"{k}.base.dxil" for k in status}
        expected.update(f"{k}.sibling.dxil" for k, v in status.items() if v)
        require({p.name for p in projected.glob("*.dxil")} == expected, "sibling inventory mismatch")
    else:
        require(not sibling_log, "provide --projected for the sibling audit")
    for k, layout in layouts(log.decode("utf8")).items():
        paths = [folder/f"{k}.{label}.ms.before.dxil" for label in ("plain", "quad")]
        paths.append(reference/f"{k}.packed.dxil")
        if projected:
            paths.append(projected/f"{k}.base.dxil")
        require(all(0 < p.stat().st_size <= dx.MAX_BYTES for p in paths), "unexpected size")
        blob = paths[0].read_bytes()
        require(all(p.read_bytes() == blob for p in paths[1:]), "different shader binary")
        ms = dx.parse(blob, True)
        scan = Scan(ms.ops, layout)
        result[k] = record = dict(sha256=sha256(blob).hexdigest(), **model(scan))
        if projected:
            trials = [t for t in record["trials"] if t["mode"] == "site" and not t["refused"]]
            if not trials:
                require(status[k] is None, "unexpected acceptance")
                record["sibling"] = "declined"
                continue
            require(len(trials) == 1 and status[k] and trials[0]["slot_entries"] == status[k][0],
                    "selected entries or order differ from static proof")
            path = projected/f"{k}.sibling.dxil"
            require(0 < path.stat().st_size <= dx.MAX_BYTES, "unexpected sibling size")
            data = path.read_bytes()
            def fixed_parts(raw):
                return {p: v for p, v in dx.container(raw, True).items() if p not in (b"HASH", b"DXIL")}
            require(fixed_parts(data) == fixed_parts(blob), "changed physical interface")
            record["sibling"] = verify_sibling(ms, scan, data, *status[k])
    return report


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("folder", type=Path)
    ap.add_argument("--reference", required=True, type=Path)
    ap.add_argument("--projected", type=Path, help="verify actual archived_table_siblings output")
    ap.add_argument("--sibling-log", type=Path, help="defaults to PROJECTED.log")
    args = ap.parse_args()
    print(json.dumps(analyze(args.folder, args.reference, args.projected, args.sibling_log),
                     indent=2, sort_keys=True))
