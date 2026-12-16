"""Verify pixel raw-SRV projection using two trusted Puffin SDK dumps.

Pass the projected dump directory and a successful draw-archive directory
with shifted PS blobs (including exact links). The adjacent .log files
supply the input contracts. No title data is needed outside those archives.

Check every projected t128+ space1 raw load in the selected pixel stage.
Require the old packed two-bit bias and the entire old address expression,
plus a single new offset from its own USER_ZERO-dependent b0 suffix lane.
Only those offset helpers may be shared. Preserve the ordered residual SSA
trace, declarations, other resources and all signature/PSV dependencies.

The receipt supplies the heap slot and logical byte extents. The host must
separately guarantee actual descriptor identity, ownership, offset alignment,
physical bounds including bias, no 32-bit wrap and correct record writes.
This is a static proof for a restricted emitter subset, with no GPU execution.
"""
import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass, replace
from hashlib import sha256
import json
from pathlib import Path
import re
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_draw_packet as packet
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import require
import translation_mesh_projection as model
from translation_mesh_projection import literal, words

RAW = "dx.op.rawBufferLoad."
BIND = "dx.op.createHandleFromBinding"
ANNOTATE = "dx.op.annotateHandle"
HEAP = "dx.op.createHandleFromHeap"
CB = "dx.op.cbufferLoadLegacy.i32"
MIN = "dx.op.binary.i32"


def num(n, ty=3):
    # Puffin emits i1, i8 and i32 as type IDs 1, 2 and 3 in these PS blobs.
    return 4, ty, (2*n,)


@dataclass(frozen=True)
class Plan:
    offset: int
    suffix: int
    heap: int
    raw: tuple

    def __post_init__(self):
        require(0 < self.offset < self.suffix < 64 and self.offset % 4 == self.suffix % 4 == 0
                and 0 < self.heap < 1_000_000 and 0 < len(self.raw) <= 16
                and self.width <= 64, "invalid offset, heap, suffix or root count")
        require(all(reg == 128+i and 16 <= size <= 65536 and size % 4 == 0
                    for i, (reg, size) in enumerate(self.raw)), "invalid promoted register order or logical extent")

    @property
    def width(self):
        return model.padded(self.suffix + len(self.raw))

    @property
    def regs(self):
        return {r for r, _ in self.raw}


def receipt(log):
    pair = r"([0-9a-f]{16}\+[0-9a-f]{16})"
    entries, skipped = {}, {}
    require("test result: ok. 1 passed; 0 failed;" in log, "missing successful SDK run")
    for line in log.splitlines():
        if line.startswith(("skipped ", "declined ", "projected ")):
            spec = r" offset=(\d+) suffix=(\d+) heap=(\d+) raw=(\d+:\d+(?:,\d+:\d+)*)"
            m = re.fullmatch(r"projected "+pair+spec, line) if line.startswith("projected ") else (
                re.fullmatch(r"(?:skipped|declined) "+pair, line))
            require(m and m[1] not in entries and m[1] not in skipped, "bad or duplicate pair")
            if line.startswith("projected "):
                raw = tuple(tuple(map(int, entry.split(":"))) for entry in m[5].split(","))
                entries[m[1]] = Plan(int(m[2]), int(m[3]), int(m[4]), raw)
            else:
                skipped[m[1]] = line.split()[0]
    summary = re.findall(r"^fed projection pairs=(\d+) accepted=(\d+)\r?$", log, re.MULTILINE)
    require(entries and len({entry.heap for entry in entries.values()}) == 1
            and log.count("fed projection pairs=") == 1 and
            summary == [(str(len(entries)+len(skipped)), str(len(entries)))], "incomplete SDK receipt")
    return entries, skipped


class Trace:
    def __init__(self, ops, width):
        self.ops = ops
        self.defs = {op.result: op for op in ops if op.result is not None}
        self.users = defaultdict(list)
        self.decls = {}
        for op in ops:
            if op.name.startswith("dx.op."):
                require(self.decls.setdefault(op.name, op.traits) == op.traits, "inconsistent call")
            for x in op.args:
                if isinstance(x, int):
                    self.users[x].append(op)
        self.cb = model.annotated(self.defs, (0, 0, 0, 2), (13, width*4))
        self.omit = set()
        self.change = {}

    def residual(self):
        out = [self.change.get(op.result, op) for op in self.ops if op.result not in self.omit]
        require(not any(x in self.omit for op in out for x in op.args if isinstance(x, int)),
                "private address or handle escaped")
        return out

    def bin_rhs(self, value, opcode, rhs):
        op = self.defs.get(value)
        require(op and op.name == "binary" and op.traits == (opcode,) and len(op.args) == 2
                and op.args[1] == num(rhs), "unexpected packed bias")
        return op.args[0]

    def old_address(self, reg, load):
        at = load.args[2]
        add = self.defs.get(at)
        disp = 0
        if add and add.name == "binary" and add.traits == (0,):
            a, b = add.args
            at, disp = (a, literal(b)) if isinstance(a, int) else (b, literal(a))
        require(disp is not None and disp >= 0 and disp % 4 == 0, "unproved raw displacement")
        if reg == 128:
            bits = self.bin_rhs(self.bin_rhs(at, 7, 2), 10, 3)
        else:
            bits = self.bin_rhs(at, 10, 12)
            if reg > 129:
                bits = self.bin_rhs(bits, 8, 2*(reg-129))
        ex = self.defs.get(bits)
        require(ex and ex.name == "extract" and len(ex.args) == 1, "missing packed word")
        cb = self.defs[ex.args[0]]
        require(cb.name == CB and cb.args[1] == self.cb and isinstance(cb.args[2], int),
                "packed bias is not an original dynamic b0 field")
        return bits, disp + 4*literal(load.args[4]).bit_count()

    def tag(self, op, reg, address):
        require(op.name == RAW+"f32" and op.result is not None and len(op.args) == 6
                and op.args[0] == num(139) and op.args[3] == (3, 3, ())
                and op.args[4] in tuple(num(i, 2) for i in (1, 3, 7, 15))
                and op.args[5] == num(4), "unexpected raw opcode, shape, mask or alignment")
        self.change[op.result] = replace(op, args=(op.args[0], ("raw", reg), address, *op.args[3:]))


def original(trace, plan):
    # Root handle formation may have been sunk into a branch. Do not
    # require its original block to dominate other distinct root uses.
    found, bias = {}, set()
    for bind in trace.ops:
        if bind.name != BIND:
            continue
        lo, hi, space, kind = words(bind.args[1])
        if (space, kind) != (1, 0) or hi < 128 or lo >= 252:
            continue
        require(lo == hi and lo in plan.regs and lo not in found and bind.args[0] == num(217)
                and bind.args[2:] == (num(lo), num(0, 1)), "unknown or varying raw root")
        uses = trace.users[bind.result]
        require(len(uses) == 1 and uses[0].name == ANNOTATE and uses[0].args[:2] == (num(216), bind.result)
                and words(uses[0].args[2]) == (11, 0), "unknown or escaped raw root")
        ann = uses[0]
        trace.omit.update((bind.result, ann.result))
        end = 0
        for load in trace.users[ann.result]:
            require(load.args[1] == ann.result, "raw handle escaped")
            trace.tag(load, lo, load.args[2])
            bits, high = trace.old_address(lo, load)
            end = max(high, end)
            bias.add(bits)
        require(0 < end <= plan.raw[lo-128][1], "load exceeds declared logical end")
        found[lo] = end
    require(set(found) == plan.regs and len(bias) == 1, "wrong root inventory or inconsistent bias")
    return found


def heap_handle(trace, plan):
    handles = []
    for op in trace.ops:
        if op.name != HEAP or len(op.args) != 4:
            continue
        slot = op.args[1]
        if isinstance(slot, int):
            clamp = trace.defs[slot]
            if clamp.name != MIN or clamp.args[:2] != (num(40), num(plan.heap)):
                continue
            cap = literal(clamp.args[2])
            require(cap is not None and plan.heap < cap < 1_000_000 and clamp.block == 0
                    and trace.users[slot] == [op], "invalid, shared or null heap clamp")
            trace.omit.add(slot)
        elif slot != num(plan.heap):
            continue
        require(op.block == 0 and op.args[0] == num(218) and op.args[2:] == (num(0, 1), num(0, 1)),
                "nonuniform or sampler heap handle")
        uses = trace.users[op.result]
        require(len(uses) == 1 and uses[0].block == 0 and uses[0].name == ANNOTATE
                and uses[0].args[:2] == (num(216), op.result)
                and words(uses[0].args[2]) == (11, 0), "heap view escaped or changed shape")
        handles.append(uses[0].result)
        trace.omit.update((op.result, uses[0].result))
    require(len(handles) == 1, "missing or ambiguous shared heap view")
    return handles[0]


def offsets(trace, plan):
    rows = trace.users[trace.cb]
    boot = [o for o in rows if o.name == CB and literal(o.args[2]) is not None]
    require(len(boot) == 1 and len(trace.users[boot[0].result]) == 1, "missing or ambiguous zero")
    zero = trace.users[boot[0].result][0].result
    fields = {}
    for op in rows:
        require(op.name == CB and op.args[:2] == (num(59), trace.cb) and op.block == 0,
                "unexpected b0 use")
        addr = trace.defs.get(op.args[2])
        if not addr or addr.name != "binary" or addr.traits != (0,):
            continue
        row = literal(addr.args[0])
        if row is None or 4*row < plan.suffix:
            continue
        require(4*row < plan.width and addr.args[1:] == (zero,) and addr.block == 0
                and trace.users[op.result], "unknown suffix address")
        trace.omit.update((addr.result, op.result))
        for ex in trace.users[op.result]:
            require(ex.name == "extract" and ex.block == 0 and ex.args == (op.result,)
                    and ex.traits in ((0,), (1,), (2,), (3,)) and ex.result is not None,
                    "invalid suffix extraction")
            i = 4*row + ex.traits[0] - plan.suffix
            require(0 <= i < len(plan.raw) and trace.users[ex.result], "padding or dead suffix")
            fields[ex.result] = plan.raw[i][0]
            trace.omit.add(ex.result)
    require(set(fields.values()) == plan.regs, "incomplete offset suffix")
    # Restore just the b0 extent and verify the rest of the original reads
    # after erasing the private offset path. This pins the exact zero lane.
    ann = trace.defs[trace.cb]
    code, source, (tag, ty, (kind, _)) = ann.args
    trace.change[trace.cb] = replace(ann, args=(code, source, (tag, ty, (kind, num(4*plan.suffix)))))
    return fields


def projected(trace, plan):
    heap = heap_handle(trace, plan)
    fields = offsets(trace, plan)
    seen = set()
    for op in trace.users[heap]:
        require(op.name.startswith(RAW) and op.args[1] == heap, "shared view escaped")
        add = trace.defs.get(op.args[2])
        require(add and add.name == "binary" and add.traits == (0,) and len(add.args) == 2,
                "missing exact byte addition")
        x, y = add.args
        require((x in fields) != (y in fields), "ambiguous suffix use")
        word, old = (x, y) if x in fields else (y, x)
        trace.omit.add(add.result)
        trace.tag(op, fields[word], old)
        seen.add(word)
    require(seen == fields.keys(), "unused suffix offset")


def compare(left, right, layout, plan):
    require(plan.suffix == plan.offset + layout.width, "suffix aliases payload or changes offset")
    packet.trace(left, layout, plan.offset)
    a, b = Trace(left, plan.suffix), Trace(right, plan.width)
    require(a.decls == b.decls, "call shape or intrinsic inventory changed")
    bounds = original(a, plan)
    projected(b, plan)
    old, new = a.residual(), b.residual()
    packet.trace(new, layout, plan.offset)
    require(len(old) == len(new), "unmodeled operation count")
    for i, (x, y) in enumerate(zip(model.normalized(old), model.normalized(new), strict=True)):
        require(x == y, f"unmodeled residual at {i}")
    return dict(raw_loads=len(a.change), roots=len(bounds), required_unbiased_end=bounds,
                ordinary_helpers=len(a.omit), projected_helpers=len(b.omit))

def strip_psv(data, regs):
    count = dx.u32(data, 52)
    require(dx.u32(data, 56) == 24 and count > len(regs), "bad PSV shape")
    wanted = {(4, 1, r, r, 11, 0) for r in regs}
    body = []
    for j in range(count):
        item = struct.unpack_from("<6I", data, 60+24*j)
        if item in wanted:
            wanted.remove(item)
        else:
            body.append(struct.pack("<6I", *item))
    require(not wanted, "missing raw PSV entries")
    return data[:52] + struct.pack("<I", len(body)) + data[56:60] + b"".join(body) + data[60+24*count:]


def erase_raw_type(types, ptr, resources, props):
    # With no SRVs left, Puffin no longer declares the ByteAddressBuffer
    # structure and pointer. Only a sampler and the last two metadata types
    # may follow them in this profile. Require each relocated type exactly.
    srvs, uavs, cbvs, samplers = resources
    require(srvs is None and uavs is None, "unhandled type relocation")
    positions = [i for i, (tag, _) in enumerate(types) if tag not in (1, 19)]
    at = positions[ptr] - 2
    require(types[0] == (1, (len(positions),)) and
            types[at:at+3] == [(19, tuple(b"struct.ByteAddressBuffer")), (20, (0, 3)), (8, (ptr-1, 0))],
            "unknown raw type relocation")
    tail = [(11, ("view", 3)), (7, (64,))]
    if samplers:
        tail = [(19, tuple(b"struct.SamplerState")), (20, (0, 3)), (8, (ptr+1, 0))] + tail
    require(types[at+3:] == tail and len(props) == 2 and props[1][:2] == (4, len(positions)-1),
            "unproved metadata type use")
    if samplers:
        require(all(o[1] == (3, ptr+2, ()) for o in samplers), "unexpected sampler type")
        samplers = tuple((o[0], (3, ptr, ()), *o[2:]) for o in samplers)
        tail[2] = 8, (ptr-1, 0)
    # No declared raw SRV or UAV survives. The SDK requires bit 4 off
    # even though the new heap descriptor is annotated as a raw SRV.
    require(props[0] == num(0) and literal(props[1]) & 16, "missing raw-buffer flag")
    props = props[0], num(literal(props[1]) ^ 16, len(positions)-3)
    types = [(1, (len(positions)-2,)), *types[1:at], *tail]
    return types, (None, None, cbvs, samplers), props


def check_abi(a, b, plan):
    sfi, _, (md, props), decl, types, sig = model.width_abi(a, plan.suffix)
    new = model.width_abi(b, plan.width)
    srvs, uavs, cbvs, samplers = md["dx.resources"]
    keep, dropped, raw_ptrs = [], set(), set()
    for i, item in enumerate(srvs):
        idx, ptr, name, space, reg, count, kind, stride, extra = item
        require(idx == num(i), "non-sequential SRV index")
        if literal(space) == 1 and literal(reg) in plan.regs:
            require((ptr[0], ptr[2], name, count, kind, stride, extra)
                    == (3, (), "", num(1), num(11), num(0), None)
                    and literal(reg) not in dropped, "unexpected raw SRV metadata")
            raw_ptrs.add(ptr[1])
            dropped.add(literal(reg))
        else:
            keep.append((num(len(keep)), *item[1:]))
    require(dropped == plan.regs and len(raw_ptrs) == 1, "wrong raw declarations")
    resources = (tuple(keep) or None, uavs, cbvs, samplers)
    if not keep:
        types, resources, props = erase_raw_type(types, raw_ptrs.pop(), resources, props)
    expected = (sfi, new[1], ({**md, "dx.resources": resources}, props), decl, types, sig)
    # Full PSV bytes were independently checked before this call.
    require(expected == new, "unmodeled flag, resource, function or metadata change")


def check_pair(dynamic, fed, layout, plan):
    before, after = [dx.container(data, False) for data in (dynamic, fed)]
    before[b"PSV0"] = strip_psv(before[b"PSV0"], plan.regs)
    require(all(before[k] == after[k] for k in before if k != b"DXIL"),
            "unmodeled DXBC signature, PSV or feature change")
    a, b = [dx.parse(data, False) for data in (dynamic, fed)]
    require(a.rows == b.rows and a.accesses == b.accesses and a.deps == b.deps,
            "unmodeled signature or dependency change")
    check_abi(a, b, plan)
    counts = compare(a.ops, b.ops, layout, plan)
    return dict(**counts, dynamic_sha256=sha256(dynamic).hexdigest(), fed_sha256=sha256(fed).hexdigest(),
                before=dict(ops=len(a.ops), **model.pressure(a.ops)),
                after=dict(ops=len(b.ops), **model.pressure(b.ops)))


def audit(folder, reference):
    def read(path):
        require(0 < path.stat().st_size <= dx.MAX_BYTES, "bad shader or receipt size")
        return path.read_bytes()
    log, control = [read(path.with_name(path.name+".log")) for path in (folder, reference)]
    plans, skipped = receipt(log.decode("utf8"))
    prior, _ = packet.receipt(control.decode("utf8"))
    require(plans.keys() | skipped.keys() == prior.keys(), "different pair inventory")
    require(all((reason == "skipped") == ("vs" in prior[key]) for key, reason in skipped.items()),
            "inconsistent non-mesh skips")
    accepted, files = [], set()
    for key, spec in plans.items():
        slots = prior[key]
        require("ms" in slots and slots["ms"].width == spec.offset
                and spec.offset + slots["ps"].width == spec.suffix, "invalid pair layout")
        stem = key.replace("+", ".") + f".{spec.offset}"
        names = [f"{stem}.{arm}.dxil" for arm in ("dynamic", "fed")]
        files.update(names)
        dynamic, fed = (read(folder / name) for name in names)
        require(dynamic == read(reference / f"{stem}.shifted.dxil"), "dynamic bytes differ")
        result = check_pair(dynamic, fed, slots["ps"], spec)
        accepted.append(dict(**result, offset=spec.offset, suffix=spec.suffix, width=spec.width,
                             heap=spec.heap, max_bytes=dict(spec.raw)))
    require(files == {f.name for f in folder.glob("*.dxil")}, "unexpected shader inventory")
    return dict(receipt_sha256=sha256(log).hexdigest(), reference_receipt_sha256=sha256(control).hexdigest(),
                other=Counter(skipped.values()), pairs=accepted)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("reference", type=Path)
    args = parser.parse_args()
    print(json.dumps(audit(args.folder, args.reference), indent=2))
