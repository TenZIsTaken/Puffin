"""Bounded CPU differential on SDK dumps of the two b7a8 mesh translations.

Run the complete acyclic shader, including the actual post-optimization group
diamond and barrier. Interpret exactly 128 invocations and 32-lane waves.
All resources are test data. No shader compilation, driver or game use.
Float arithmetic uses a common CPU model, not a hardware bit-exact oracle.
"""
import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass
from hashlib import sha256
import json
import math
import operator
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_mesh_prefix_audit import Mesh, compare, interface, require, stamp
from translation_wave_work import MAX_BYTES


STAGE = "b7a81f5b96f4ca93"
APPROVED = ("a8c7ee53a30bfda6b5b0d163c225360e743418b1c46d3e22ecc921eafddf562e",
            "176c29840a7188561c76231f355597cee6d210bf811eb98175a196de4e9afd8c")
MASK = (1 << 32) - 1
USER, TABLE, ROOT = -1, -253, -4
F32, I32 = struct.Struct("<f"), struct.Struct("<I")
INT_OPS = {"add": operator.add, "sub": operator.sub, "mul": operator.mul,
           "and": operator.and_, "or": operator.or_, "xor": operator.xor}
FLOAT_OPS = {"fadd": operator.add, "fmul": operator.mul, "fsub": operator.sub, "fdiv": operator.truediv}
CMP = {"eq": operator.eq, "ne": operator.ne, "lt": operator.lt, "le": operator.le,
       "gt": operator.gt, "ge": operator.ge}
UNARY = {6: abs, 7: lambda x: min(1., max(0., x)), 12: math.cos, 13: math.sin,
         24: math.sqrt, 25: lambda x: 1 / math.sqrt(x),
         26: lambda x: math.copysign(round(abs(x)), x),
         29: lambda x: math.copysign(math.trunc(abs(x)), x)}
MAX_WORDS = 32768


def signed(x):
    return x - (1 << 32) if x >= 1 << 31 else x


def bits(x):
    require(math.isfinite(x), "nonfinite conversion")
    return I32.unpack(F32.pack(x))[0]


def fp(x):
    result = F32.unpack(I32.pack(x))[0]
    require(math.isfinite(result), "nonfinite float operand")
    return result


def literal(text):
    """All register contents are DWORD bit patterns. Negative tokens name SSA values."""
    token = text.strip().split()[-1]
    if re.fullmatch(r"%[1-9]\d*", token):
        return -int(token[1:])
    if token == "undef":
        return None
    if token in ("true", "false"):
        return int(token == "true")
    if re.fullmatch(r"-?\d+", token):
        value = int(token)
        require(-(1 << 31) <= value <= MASK, "integer out of range")
        return value & MASK
    if re.fullmatch(r"0x[\dA-Fa-f]{16}", token):
        return bits(struct.unpack(">d", bytes.fromhex(token[2:]))[0])
    require(re.fullmatch(r"-?\d+\.\d+e[+-]\d+", token), "unsupported scalar")
    return bits(float(token))


def resolve(registers, token):
    if token is None or token >= 0:
        return token
    value = registers[-token]
    require(value is not None, "undefined register")
    return value


def decode(v, op, src):
    """Predecode once. The paired audit already requires the SDK dialect."""
    name = op.split()[0]
    if name == "phi":
        pairs = re.findall(r"\[ ([^,]+), %(\d+) \]", op)
        require(pairs and len(pairs) == op.count("["), "bad phi")
        return v, name, {int(edge): literal(word) for word, edge in pairs}
    if name == "call":
        call = re.fullmatch(r"call [\w%.]+ @dx\.op\.([\w.]+)\((.+)\)", op)
        require(call, "unknown call")
        args = call[2].replace(" }", "").split(", ")
        return v, int(args[0].split()[1]), tuple(literal(arg) for arg in args[1:])
    if name in ("br", "ret"):
        return v, name, tuple(-val for val in src)
    if name in ("icmp", "fcmp"):
        name += "." + op.split()[1]
    if name in ("bitcast", "trunc", "zext", "uitofp", "sitofp", "fptoui"):
        return v, name, (literal(op.split(" to ")[0]),)
    if name == "getelementptr":
        require("addrspace(3)* @lds" in op, "unexpected pointer")
        return v, name, (literal(op),)
    if name in ("load", "store"):
        require("addrspace(3)*" in op, "unexpected storage")
        return v, name, tuple(-val for val in src)
    require(name in INT_OPS or name in FLOAT_OPS or name in ("shl", "lshr", "extractvalue", "select")
            or name.startswith(("icmp.", "fcmp.")), "unknown instruction")
    return v, name, tuple(literal(part) for part in op.split(", "))


@dataclass(frozen=True)
class Resource:
    kind: int
    data: tuple

    def __post_init__(self):
        require(self.kind in (1, 10, 11, 13) and 0 < len(self.data) <= MAX_WORDS, "resource shape")
        require(all(type(word) is int and 0 <= word <= MASK for word in self.data), "bad resource word")
        require(self.kind == 11 or len(self.data) % 4 == 0, "misaligned vector resource")


@dataclass(frozen=True)
class Pack:
    resources: dict
    counts: tuple
    typed: bool
    bias: int


def pack(counts, typed=False, bias=0):
    """A small test-only bindless heap with separate table and root buffers."""
    require(bias in (0, 4, 8, 12) and 1 <= len(counts) <= 4, "case bounds")
    require(all(1 <= v <= 128 and 1 <= p <= 128 for v, p in counts), "mesh counts")
    # User row one includes the dynamic zero and a biased raw mesh view.
    k = bias // 4
    a, b, c = k, 8 * k, 16 * k
    user = [32 * a, 32 * b, 32 * c, 1 | (int(typed) << 28), 0, 0, bias << 28, 2]
    # Distinct descriptor roles. t252 is a DWORD array, not a GPU address.
    table = [3] * 128
    for word, slot in [(a + 86, 4), (b + 1, 5), (a + 89, 6), (b + 4, 7), (b + 5, 8), (a + 73, 9)]:
        table[word] = slot
    geometry = [0] * 2048
    start = bias // 4
    geometry[start] = len(counts)
    geometry[start + 1] = 768
    triangles = start + 4 * len(counts) + 3
    for group, (vertices, primitives) in enumerate(counts):
        header = start + 4 * group + 3
        geometry[header] = vertices - 1 | ((primitives - 1) << 7)
        geometry[header + 1] = (128 * group) << 16
        for n in range(primitives):
            first = n % max(1, vertices - 2)
            indices = [(first + j) % vertices for j in range(3)]
            geometry[triangles + 128 * group + n] = sum(i << (7 * k) for k, i in enumerate(indices))
        for n in range(vertices):
            geometry[triangles + 768 + n // 2] |= n << (16 * (n % 2))

    root = [0] * 4096
    for stream in range(4):
        base = 256 + 3072 * stream
        root[stream] = (base << 7) | (12 << 3)
        for n in range(128):
            at = base // 4 + n * 3
            root[at:at + 3] = [0x10002000 + n * 127, 0x2000 + n, 0]
            if stream == 0:
                x, y = ((20, 20), (210, 20), (110, 210))[n % 3]
                root[at:at + 2] = [y + k, (x + n // 6 - k) << 16]
    root[24:27] = [bits(0.5), bits(-0.875), bits(-0.875)]
    root[28:31] = [0, bits(1 / 128), bits(1 / 128)]
    lookup = [0] * 64
    for n in range(len(counts)):
        lookup[4 * n] = n
    offsets = [0] * 64
    offsets[2] = 10 if k % 2 == 0 else 0
    transforms = [0] * 128
    for i in range(0, len(transforms), 4):
        transforms[i + (i // 4) % 4] = bits(1.)
    tex = [bits(x) for x in (0.25, 0.5, 0.75, 1.)] * 4096
    view = [0] * 128
    for i in range(0, len(view), 4):
        view[i + (i // 4 + 2) % 4] = bits(1.)
    resources = {
        USER: Resource(13, tuple(user)), TABLE: Resource(11, tuple(table)), ROOT: Resource(11, tuple(root)),
        0: Resource(1, tuple(tex)),
        1: Resource(10, tuple(lookup)), 2: Resource(11, tuple(geometry)),
        3: Resource(11, (0,) * 512), 4: Resource(11, tuple(offsets)), 5: Resource(11, (0,) * 16),
        6: Resource(11, (k, k << 16) + (0,) * 126),
        7: Resource(11, tuple(transforms)), 8: Resource(11, tuple(view)),
        9: Resource(11, (0,) * 64), 10: Resource(1, tuple(tex)),
    }
    return Pack(resources, tuple(counts), typed, bias)


def arithmetic(op, args):
    x = args[0]
    if op in INT_OPS:
        return INT_OPS[op](x, args[1]) & MASK
    if op in FLOAT_OPS:
        return bits(FLOAT_OPS[op](fp(x), fp(args[1])))
    if op in ("shl", "lshr"):
        require(args[1] < 32, "undefined shift")
        return (x << args[1]) & MASK if op == "shl" else x >> args[1]
    if isinstance(op, str) and op.startswith(("icmp.", "fcmp.")):
        y = args[1]
        if op[0] == "f":
            x, y = fp(x), fp(y)
        elif op[5] == "s":
            x, y = signed(x), signed(y)
        return int(CMP[op[-2:]](x, y))
    if op == "select":
        require(x in (0, 1), "undefined select")
        return args[1 if x else 2]
    if op in ("bitcast", "zext"):
        return x
    if op == "trunc":
        return x & 1
    if op == "uitofp":
        return bits(x)
    if op == "sitofp":
        return bits(signed(x))
    if op == "fptoui":
        n = math.trunc(fp(x))
        require(0 <= n <= MASK, "out-of-range fptoui")
        return n
    if op == "extractvalue":
        require(type(x) is tuple and args[1] < len(x) and x[args[1]] is not None, "invalid extract")
        return x[args[1]]
    if op == 40:
        return min(x, args[1])
    if op == 35:
        return bits(max(fp(x), fp(args[1])))
    if op == 46:
        return bits(fp(x) * fp(args[1]) + fp(args[2]))
    if op == 49:
        return (x * args[1] + args[2]) & MASK
    if op in (51, 52):
        width, offset, source = args
        require(1 <= width <= 31 and offset < 32 and width + offset <= 32, "bitfield range")
        value = (source >> offset) & ((1 << width) - 1)
        if op == 51 and value >> (width - 1):
            value -= 1 << width
        return value & MASK
    if op == 130:
        return int.from_bytes(struct.pack("<e", fp(x)), "little")
    if op == 131:
        return bits(struct.unpack("<e", (x & 65535).to_bytes(2, "little"))[0])
    if op in UNARY:
        return bits(UNARY[op](fp(x)))
    raise ValueError("unsupported arithmetic")


class Group:
    """Check every access before reading. No implicit out-of-range or null behavior."""

    def __init__(self, data, group, words):
        self.resources = data.resources
        self.group = group
        self.shared = [None] * words
        self.arrived = set()
        self.reads = Counter()
        self.high = Counter()
        self.read_trace = defaultdict(list)
        self.exports = {}
        self.branches = {}
        self.wave_values = {}
        self.heap_indices = {}

    def view(self, index, kind):
        require(index in self.resources and self.resources[index].kind == kind, "shape or index mismatch")
        return self.resources[index].data

    def load(self, index, kind, offset, size):
        data = self.view(index, kind)
        require(0 <= offset and offset + size <= len(data), f"resource bounds {index} at word {offset}")
        self.reads[index] += 1
        self.high[index] = max(self.high[index], offset + size)
        return data[offset:offset + size]

    def step(self, lane, site, op, args):
        if op == 96:
            return lane
        if op == 94:
            require(args == (0,), "unsupported group dimension")
            return self.group
        if op == 217:
            reg, hi, space, cls, ix, flag = args
            require(reg == hi == ix and flag == 0 and (reg, space, cls) in
                    {(0, 0, 2), (252, 1, 0), (3, 1, 0)}, "unsupported binding")
            return -1 - reg
        if op == 218:
            slot, sampler, flag = args
            require((sampler, flag) == (0, 0) and 0 <= slot <= 10 and slot in self.resources, "unknown descriptor")
            require(self.heap_indices.setdefault(site, slot) == slot, "nonuniform descriptor index")
            return slot
        if op == 216:
            slot, kind, props = args
            require((kind, props) in {(13, 32), (11, 0), (1, 1033), (10, 1033)}, "unsupported view")
            self.view(slot, kind)
            return slot
        if op == 59:
            return self.load(args[0], 13, args[1] * 4, 4)
        if op == 139:
            slot, byte, extra, mask, align = args
            require(byte % 4 == 0 and extra is None and mask in (1, 3, 7, 15) and align == 4, "raw shape")
            return self.load(slot, 11, byte // 4, mask.bit_length())
        if op == 68:
            require(args[2] is None, "typed buffer offset")
            return self.load(args[0], 10, args[1] * 4, 4)
        if op == 72:
            require(args[1] == 0, "mip")
            return (len(self.view(args[0], 1)) // 4, None, None, 1)
        if op == 66:
            require(args[1] == 0 and args[3:] == (None,) * 5, "1D texture coordinates")
            return self.load(args[0], 1, args[2] * 4, 4)
        if op == 118:
            # Lanes execute this static call in increasing order. Require a
            # uniform source so this result is independent of physical lane order.
            first = self.wave_values.setdefault((site, lane // 32), args[0])
            require(first == args[0], "active wave source varies")
            return first
        if op == "getelementptr":
            require(0 <= args[0] < len(self.shared), "TGSM address")
            return args[0]
        if op == "store":
            value, address = args
            require(0 <= address < len(self.shared) and type(value) is int and 0 <= value <= MASK
                    and lane == 0 and not self.arrived and self.shared[address] is None, "TGSM write")
            self.shared[address] = value
            return None
        if op == 80:
            require(args == (9,) and lane not in self.arrived and self.shared
                    and None not in self.shared, "TGSM barrier")
            self.arrived.add(lane)
            return None
        if op == "load":
            require(0 <= args[0] < len(self.shared), "TGSM address")
            require(len(self.arrived) == 128, "load before complete barrier")
            return self.shared[args[0]]
        if op in (168, 169, 171):
            key = (op, lane, *args[:3]) if op == 171 else (op, lane)
            require(key not in self.exports, "duplicate output")
            self.exports[key] = args
            return None
        return arithmetic(op, args)

    def check(self, counts):
        v, p = counts
        if self.shared:
            require(len(self.arrived) == 128, "missing group barrier")
        expected = {(168, lane) for lane in range(128)}
        expected.update((169, lane) for lane in range(p))
        expected.update((171, lane, row, 0, col) for lane in range(v)
                        for row, width in enumerate((4, 4, 2, 1, 3, 4, 3, 4)) for col in range(width))
        require(self.exports.keys() == expected, "incomplete or unexpected output")
        for key, words in self.exports.items():
            op, lane = key[:2]
            if op == 168:
                require(words == counts, "count mismatch")
            if op == 169:
                require(words[0] == lane and all(x < v for x in words[1:]), "out-of-range index")
            if op == 171:
                require(words[-1] == lane and math.isfinite(fp(words[-2])), "bad vertex")
        return self


class Program:
    def __init__(self, text, shared_words):
        mesh = Mesh(text)
        self.graph = g = mesh.g
        require(len(g.code) <= 64 and len(mesh.ops) <= 1200 and max(mesh.ops) <= 1400, "program size")
        require(all(t > b for b, targets in g.succ.items() for t in targets)
                and list(g.code) == sorted(g.code), "acyclic, forward-only CFG required")
        require(0 <= shared_words <= 8, "TGSM size")
        self.size, self.words = max(mesh.ops) + 1, shared_words
        self.prefix_block = g.succ[0][0] if shared_words else 0
        self.code = {b: [decode(*row) for row in rows] for b, rows in g.code.items()}

    def run(self, data, gid):
        require(0 <= gid < len(data.counts), "group ID")
        state = Group(data, gid, self.words)
        registers = [[None] * self.size for _ in range(128)]
        pending = defaultdict(dict)
        pending[0] = {lane: None for lane in range(128)}
        returned = set()
        for b, rows in self.code.items():
            active = sorted(pending[b])
            if not active:
                continue
            for j, (v, op, tokens) in enumerate(rows):
                if op == 80:
                    require(len(active) == 128, "divergent group barrier")
                for lane in active:
                    reg = registers[lane]
                    try:
                        if op == "phi":
                            value = resolve(reg, tokens[pending[b][lane]])
                        elif op == "br":
                            targets = self.graph.succ[b]
                            if tokens:
                                choice = resolve(reg, tokens[0])
                                require(choice in (0, 1), "invalid branch predicate")
                                state.branches[b, lane] = choice
                                target = targets[1 - choice]
                            else:
                                target, = targets
                            require(lane not in pending[target], "duplicate arrival")
                            pending[target][lane] = b
                            continue
                        elif op == "ret":
                            require(lane not in returned, "duplicate return")
                            returned.add(lane)
                            continue
                        else:
                            args = tuple(resolve(reg, token) for token in tokens)
                            if op in (59, 66, 68, 72, 139):
                                region = "leader" if b == self.prefix_block and op == 139 else "ordinary"
                                state.read_trace[region, lane].append((op, args))
                            value = state.step(lane, (b, j), op, args)
                        if v is not None:
                            require(value is not None, "undefined result")
                            reg[v] = value
                    except (ValueError, ArithmeticError, IndexError, KeyError, TypeError) as exc:
                        raise ValueError(f"group {gid}, block {b}, row {j}, op {op}, lane {lane}: {exc}") from exc
        require(len(returned) == 128, "missing return")
        return state.check(data.counts[gid])


def geometry(state, data):
    """Check emitted indices and clip coordinates against direct CPU formulas."""
    v, p = data.counts[state.group]
    positions = []
    shift = data.bias // 4
    for n in range(v):
        xy = ((20, 20), (210, 20), (110, 210))[n % 3]
        x = (xy[0] + n // 6 - shift) / 128 - 0.875
        y = (xy[1] + shift) / 128 - 0.875
        expected = (x, y, 0.5, 1.)
        actual = tuple(state.exports[171, n, 0, 0, j][-2] for j in range(4))
        require(actual == tuple(map(bits, expected)), "unexpected clip coordinate bits")
        require(-1 < x < 1 and -1 < y < 1, "offscreen position")
        positions.append((x, y))
    visible = 0
    for n in range(p):
        first = n % max(1, v - 2)
        indices = tuple((first + j) % v for j in range(3))
        require(state.exports[169, n] == (n, *indices), "triangle indices")
        (x, y), (u, w), (s, t) = (positions[i] for i in indices)
        area = (u - x) * (t - y) - (s - x) * (w - y)
        require(bool(area) == (v >= 3), "unexpected degeneracy")
        visible += bool(area)
    return visible


def compare_group(control, trial, data, gid):
    a, b = (program.run(data, gid) for program in (control, trial))
    require(list(a.exports.items()) == list(b.exports.items()), "different output mask, order or bits")
    require(a.high == b.high, "different address extent")
    old, new = list(control.code), list(trial.code)
    block_map = dict(zip(new[2:], old, strict=True))
    branches = [((block_map[k], lane), value) for (k, lane), value in b.branches.items() if k]
    require(branches == list(a.branches.items()), "different branch decisions")
    for lane in range(128):
        require(b.branches[0, lane] == (lane == 0), "wrong leader")
        require(a.read_trace["ordinary", lane] == b.read_trace["ordinary", lane],
                "different ordinary read")
        expected = a.read_trace["leader", 0]
        require(len(expected) == 5 and a.read_trace["leader", lane] == expected
                and b.read_trace["leader", lane] == (expected if lane == 0 else []),
                "unexpected entry reads")
    require(bool(a.wave_values) == data.typed, "missing wave path")
    require({((block_map[k], j), w): x for ((k, j), w), x in b.wave_values.items()} == a.wave_values,
            "different wave inputs")
    require(sum(a.reads.values()) - sum(b.reads.values()) == 5 * 127, "different modeled request count")
    nondegenerate = geometry(a, data)
    return dict(group=gid, counts=data.counts[gid], nondegenerate=nondegenerate,
                max_exclusive_bytes={str(k): 4 * h for k, h in sorted(a.high.items())},
                writes=len(a.exports), output_sha256=stamp(list(a.exports.items())),
                divergent_branches=sum(len({v for (block, _), v in a.branches.items() if block == k}) == 2
                                       for k in old),
                branch_sha256=stamp(list(a.branches.items())), wave_calls=len(a.wave_values),
                modeled_lane_reads=[sum(a.reads.values()), sum(b.reads.values())]), b.shared


def probe(before, after):
    proof = compare(before, after)
    require(proof["shared_bytes"] == 32 and proof["leader_raw_reads"] == 5, "different transport shape")
    a, b = Program(before, 0), Program(after, 8)
    cases = []
    payload = [set() for _ in range(8)]
    for typed in (False, True):
        for bias, counts in [
            (0, [(1, 1), (2, 1), (3, 1), (4, 2)]),
            (4, [(31, 33), (32, 32), (33, 31), (65, 63)]),
            (8, [(63, 65), (64, 64), (65, 64), (127, 128)]),
            (12, [(95, 97), (96, 96), (97, 95), (128, 128)]),
        ]:
            data = pack(counts, typed, bias)
            groups = []
            for gid in range(len(counts)):
                record, shared = compare_group(a, b, data, gid)
                for word, value in zip(payload, shared, strict=True):
                    word.add(value)
                groups.append(record)
            resources = [(key, r.kind, r.data) for key, r in sorted(data.resources.items())]
            cases.append(dict(typed=typed, bias=bias, synthetic_sha256=stamp(resources), groups=groups))
    require(all(len(word) > 1 for word in payload), "unchallenged shared value")
    def bad(data, expected):
        for program in (a, b):
            try:
                program.run(data, 0)
            except ValueError as exc:
                require(expected in str(exc), f"wrong refusal {exc}")
            else:
                raise ValueError(f"missing refusal {expected}")
    truncated = pack([(3, 1)])
    truncated.resources[ROOT] = Resource(11, truncated.resources[ROOT].data[:96])
    bad(truncated, "resource bounds")
    wrong_shape = pack([(3, 1)])
    wrong_shape.resources[10] = Resource(11, (0,) * 4)
    bad(wrong_shape, "shape or index mismatch")
    unbound = pack([(3, 1)])
    del unbound.resources[4]
    bad(unbound, "unknown descriptor")

    groups = [r for c in cases for r in c["groups"]]
    vertices = sum(r["counts"][0] for r in groups)
    return dict(groups=len(groups), lane_invocations=128 * len(groups), vertices=vertices,
                vertex_components=25 * vertices, primitives=sum(r["counts"][1] for r in groups),
                nondegenerate=sum(r["nondegenerate"] for r in groups),
                writes=sum(r["writes"] for r in groups), negative_cases_per_arm=3,
                shared_distinct_values=[len(w) for w in payload],
                scope="Two real archived mesh translations on synthetic CPU inputs. Every emitted bit, "
                      "destination and lane mask compared under one CPU floating-point model. Counts, indices "
                      "and clip positions checked separately. No rasterization, device or title execution.",
                cases=cases)


def audit(control, trial, dxc):
    texts, signatures = [], []
    for folder, expected, shared in zip((control, trial), APPROVED, (0, 32), strict=True):
        path = folder / f"{STAGE}.packed.dxil"
        require(0 < path.stat().st_size <= MAX_BYTES, "unexpected size")
        data = path.read_bytes()
        require(sha256(data).hexdigest() == expected, "unrecognized archived test module")
        signatures.append(interface(data, shared))
        texts.append(subprocess.run([str(dxc), "-dumpbin", str(path)], capture_output=True, check=True,
                                    text=True, timeout=20).stdout)
        require(data == path.read_bytes(), "changed module")
    require(signatures[0] == signatures[1], "different binary interfaces")
    return dict(dxil_sha256=APPROVED, dxc_sha256=sha256(dxc.read_bytes()).hexdigest(), **probe(*texts))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("trial", type=Path)
    parser.add_argument("--dxc", type=Path, default=shutil.which("dxc"))
    args = parser.parse_args()
    try:
        require(args.dxc and args.dxc.is_file(), "SDK dxc is required")
        print(json.dumps(audit(args.control, args.trial, args.dxc), indent=2))
    except (ValueError, KeyError, IndexError, OSError, subprocess.SubprocessError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
