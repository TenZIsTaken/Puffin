"""Pin and verify a bounded address-dependency slice of the 5cf0 compute program.

Run with the lab venv, -IB scripts/translation_mask_walk.py <observed-01>.
The inputs are the original adaptive and loops exports and independent audit
receipts. No compiler, driver, title or disassembly file is used. --out writes
only an exclusive private JSON receipt. Requires blake3 for archive identity.

The slice has two explicit cuts. Start when the first mask texel is reached
and condition on continuing past intervening material tests. At a matching
key, take the 173 predecessor when using the remapped value. 222 can instead
retain the original key. Prove both inputs to that join. No claim of predicate
reachability for a given material, other access order, execution counts,
comparator output, resource lifetime, live frame cost or native equivalence.
"""
import argparse
from collections import Counter, defaultdict
from dataclasses import replace
from hashlib import sha256
import json
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_hot_tables as hot
from translation_mesh_link_audit import require
from translation_pixel_projection import num


PROGRAM = "5cf00dc39042edaf"
TRIAL_PROOF = "a4e84475453a2b647a572ca0b0d1a22b0fd2ec54cfa3d98db1b4a5ac1066a704"
T0 = ("promoted", 0, 0, 0, 11)
T1 = ("promoted", 1, 0, 27, 11)
MASK = ("promoted", 8, 1, 6, 132)
UNDEF = (3, 3, ())
NEG1 = (4, 3, (3,))
NEG32 = (4, 3, (65,))
LIMIT = 0x7fffffc0
PAIR_FIELDS = (48, 56, 16, 24, 32, 40)
SCALAR_FIELDS = (92, 100, 4)


def check_shape(layout, abi, fixed):
    prefix = [(1, "Table", 0), (0, "Other(267)", 0)]
    require(layout["stage"] == "Cs" and layout["form"] == "base"
            and layout["packed"] == "true" and layout["width"] == 24
            and layout["indexed"] == 21-fixed and layout["root"] == 40+fixed
            and layout["bundle"] == 0 and layout["rows"][:2] == prefix
            and len(layout["rows"]) == 23-fixed and len(layout["table"]) == 21
            and all(layout["table"][t[1]] == t[1:] for t in (T0, T1, MASK))
            and layout["cbvs"][0] == (128, 0, 178), "wrong mask walk layout")
    props = abi[2][1]
    psv = abi[0][b"PSV0"]
    require(len(props) == 6 and props[2:] == (
                num(4), (num(32), num(1), num(1)), num(11), (num(32),))
            and struct.unpack_from("<IIB", psv, 20) == (32, 32, 5)
            and struct.unpack_from("<III", psv, 40) == (32, 1, 1),
            "requires one 32-thread group wave")


class Witness:
    """Match exact operations by input edges, without fixing any SSA IDs."""

    def __init__(self, ops):
        self.ops = ops
        self.blocks = defaultdict(list)
        self.defs, self.term, self.marks = {}, {}, {}
        self.used = defaultdict(list)
        self.prev = defaultdict(set)
        self.selected = []
        self.order = {}
        for index, op in enumerate(ops):
            self.blocks[op.block].append(op)
            if op.result is not None:
                require(op.result not in self.defs, "duplicate definition")
                self.defs[op.result] = op
                self.order[op.result] = index
            for arg in op.args:
                if type(arg) is int:
                    self.used[arg].append(op)
            if op.name == "term":
                require(op.block not in self.term, "duplicate terminator")
                self.term[op.block] = op
                for dst in op.traits:
                    self.prev[dst].add(op.block)

    def value(self, block, name, traits, *args):
        matches = [o for o in self.blocks[block] if o.name == name and o.args == args and o.traits == traits]
        require(len(matches) == 1 and matches[0].result is not None,
                f"missing or ambiguous {name} in block {block}")
        return matches[0].result

    def mark(self, label, v):
        require(label not in self.marks, "repeated witness")
        self.marks[label] = v
        return v

    def call(self, b, name, sig, opcode, *args):
        # Type numbers refer to the frozen DXIL type table of this pair.
        return self.value(b, "dx.op."+name, (0, 32768, sig), num(opcode), *args)

    def binary(self, b, kind, x, y):
        return self.value(b, "binary", (kind,), x, y)

    def compare(self, b, kind, x, y):
        return self.value(b, "compare", (kind,), x, y)

    def lane(self, b, vector, i=0):
        return self.value(b, "extract", (i,), vector)

    def bits(self, b, value):
        return self.value(b, "cast", (3, 11), value)

    def first(self, b, value):
        return self.call(b, "waveReadLaneFirst.i32", 13, 118, value)

    def field(self, b, value, lo, width):
        return self.call(b, "tertiary.i32", 23, 52, num(width), num(lo), value)

    def edge(self, b, destinations, *predicate):
        op = self.term.get(b)
        require(op and op.traits == destinations and op.args == predicate, f"bad edge {b}")

    def gate(self, b, yes, no):
        # Predicates here are intentionally external to the arithmetic slice.
        op = self.term.get(b)
        require(op and op.traits == (yes, no) and len(op.args) == 1 and op.args[0] in self.defs,
                f"missing intervening predicate {b}")
        return self.defs[op.args[0]]

    def phi(self, b, a, av, c, cv):
        require(self.prev[b] == {a, c}, "unexpected join predecessor")
        return self.value(b, "phi", (3, a, c), av, cv)

    def loop(self, b, enter, start, tail):
        matches = [o for o in self.blocks[b] if o.name == "phi" and o.traits == (3, enter, tail)
                   and len(o.args) == 2 and o.args[0] == start]
        require(len(matches) == 1 and self.prev[b] == {enter, tail}, f"bad loop phi {b}")
        return matches[0].result, matches[0].args[1]

    def timer(self, b, enter, tail):
        count, back = self.loop(b, enter, num(0), tail)
        step = self.binary(tail, 0, count, num(1))
        require(step == back, "broken watchdog recurrence")
        more = self.mark(f"watchdog{b}", self.compare(tail, 36, step, num(4096)))
        self.edge(tail, (b, 382), more)
        self.edge(382, ())

    def coordinates(self):
        # Every flattened ID is <32. The high bits after the AND vanish.
        # UBFE strips lane offsets on x, logical shift strips them on y.
        gx, gy = [self.call(0, "groupId.i32", 13, 94, num(i)) for i in (0, 1)]
        tid = self.call(0, "flattenedThreadIdInGroup.i32", 15, 96)
        lane = self.call(0, "waveGetLaneIndex", 15, 111)
        base = self.binary(0, 10, self.first(0, tid), NEG32)
        x = self.binary(0, 0, self.binary(0, 7, gx, num(2)), self.binary(0, 10, lane, num(3)))
        y = self.binary(0, 0, self.binary(0, 7, gy, num(3)),
                        self.field(0, self.binary(0, 0, base, lane), 2, 3))
        return (self.first(2, self.mark("column", self.field(2, x, 2, 29))),
                self.first(2, self.binary(2, 8, y, num(3))))

    def texture(self, b, xy, z):
        tex = self.mark(f"mask{b}", self.call(
            b, "textureLoad.i32", 26, 66, MASK, num(0), *xy, z, UNDEF, UNDEF, UNDEF))
        x = self.lane(b, tex)
        require(len(self.used[tex]) == 1, "extra mask channel")
        return self.first(b, x)

    def walk(self):
        xy = self.coordinates()
        span = self.texture(2, xy, num(0))
        self.edge(2, (386, 3), self.compare(2, 32, span, NEG1))
        self.edge(386, (387,))
        lo = self.binary(127, 10, span, num(65535))
        hi = self.binary(127, 8, span, num(16))
        self.edge(127, (384, 128), self.mark("descending", self.compare(127, 34, lo, hi)))
        self.edge(384, (387,))
        self.edge(130, (131,))
        word, back = self.loop(131, 130, lo, 381)
        z = self.binary(131, 0, word, num(1))
        require(back == z, "bad word recurrence")
        mask = self.texture(131, xy, z)
        self.edge(131, (379, 132), self.compare(131, 32, mask, num(0)))
        self.edge(379, (380,))
        self.edge(132, (133,))
        bits, next_bits = self.loop(133, 132, mask, 377)
        bit = self.mark("first_bit", self.call(133, "unaryBits.i32", 13, 32, bits))
        record = self.binary(133, 0, bit, self.binary(133, 7, word, num(5)))
        one = self.binary(376, 7, num(1), self.binary(376, 10, bit, num(31)))
        cleared = self.mark("clear_bit", self.binary(376, 12, one, bits))
        require(cleared == next_bits, "bad mask recurrence")
        self.edge(376, (378, 377), self.compare(376, 32, bits, one))
        self.edge(378, (380,))
        self.edge(380, (383, 381), self.compare(380, 32, word, hi))
        self.edge(383, (387,))
        self.edge(387, ())
        self.timer(133, 132, 377)
        self.timer(131, 130, 381)
        return record

    def raw(self, b, view, base, disp, width=1):
        bits = self.value(0, "extract", (), ("user", 1))
        shift = self.binary(b, 8, bits, num(28 if view == T0 else 26))
        bias = self.binary(b, 10, shift, num(12))
        rel = base
        if disp:
            # The lower nine bits of the left-shifted ID are zero.
            rel = self.binary(b, 11 if view == T1 and disp == 84 else 0, base, num(disp))
        if view == T1 and disp in (16, 20):
            address = self.call(b, "binary.i32", 28, 40, self.binary(b, 0, rel, bias), num(LIMIT))
        else:
            bound = self.binary(b, 1, num(LIMIT), bias)
            address = self.binary(b, 0, self.call(b, "binary.i32", 28, 40, rel, bound), bias)
        result = self.call(b, "rawBufferLoad.f32", 30, 139, view, address, UNDEF,
                           num((1 << width)-1, 2), num(4))
        self.mark(f"read{b}_{disp}", result)
        self.selected.append(result)
        lanes = [self.lane(b, result, k) for k in range(width)]
        require(len(self.used[result]) == width and all(self.used[lane] for lane in lanes),
                "unexpected raw status use, extra channel or dead field")
        return lanes[0]

    def key(self, record):
        def base(b):
            return self.binary(b, 7, record, num(9))
        first = self.bits(133, self.raw(133, T1, base(133), 84))
        low = self.binary(133, 10, first, num(511))
        self.edge(133, (135, 134), self.compare(133, 33, low, num(511)))
        self.edge(134, (376,))
        # +16 here is the scalar key reload, not the earlier float3.
        self.gate(156, 293, 157)
        data = self.bits(157, self.raw(157, T1, base(157), 16))
        key = self.mark("key", self.field(157, data, 9, 9))
        skip = self.compare(157, 32, num(511), key)
        self.gate(157, 159, 158)
        self.edge(158, (160,))
        self.edge(159, (160,))
        self.gate(160, 292, 161)
        self.edge(161, (273, 162), skip)
        return key

    def remap(self, key):
        binding = (7, 8, (num(128), num(128), num(1), num(2, 2)))
        cb = self.call(4, "createHandleFromBinding", 17, 217, binding, num(128), num(0, 1))
        handle = self.call(4, "annotateHandle", 19, 216, cb, (7, 7, (num(13), num(65536))))

        def row(b, n):
            return self.call(b, "cbufferLoadLegacy.i32", 21, 59, handle, num(n))
        nine = self.lane(162, row(162, 9))
        self.edge(162, (164, 163), self.compare(162, 32, nine, key))
        ten = row(163, 10)
        hit = self.compare(163, 32, key, self.lane(163, ten))
        ok = self.value(163, "select", (), num(1), num(0), hit)
        take = self.value(163, "select", (), self.lane(163, ten, 1), num(0), hit)
        other = row(164, 9)
        self.edge(163, (165,))
        self.edge(164, (165,))
        matched = self.phi(165, 163, ok, 164, num(1))
        mapped = self.mark("mapped", self.phi(165, 163, take, 164, self.lane(164, other, 1)))
        weight = self.phi(165, 163, self.value(163, "select", (), self.lane(163, ten, 2), num(0), hit),
                          164, self.lane(164, other, 2))
        self.edge(165, (167, 166), self.compare(165, 33, matched, num(0)))
        self.edge(166, (224,))
        self.gate(167, 169, 168)
        self.edge(168, (170,))
        self.edge(169, (170,))
        # The .z coefficients and material predicates are not inputs to
        # the comparator. Both conditional wave votes precede the .y path.
        self.value(170, "cast", (4, 11), weight)
        for b, yes, no in ((170, 172, 171), (172, 174, 173)):
            vote = self.gate(b, yes, no)
            require(vote.block == b and vote.name == "dx.op.waveAnyTrue"
                    and vote.traits == (0, 32768, 68) and vote.args[0] == num(113)
                    and len(vote.args) == 2, "missing material wave vote")
        self.edge(171, (222,))
        self.edge(173, (223,))
        self.edge(221, (222,))
        self.edge(222, (223,))
        source = self.mark("source", self.phi(223, 173, mapped, 222, key))
        broadcast = self.first(223, source)
        self.edge(223, (224,))
        return self.phi(224, 166, key, 223, broadcast)

    def body(self, record, target):
        base = self.mark("stride", self.binary(224, 2, target, num(136)))
        first = self.raw(224, T0, base, 0)
        self.gate(224, 226, 225)
        self.edge(225, (227,))
        self.edge(226, (227,))
        self.raw(227, T0, base, 96)
        self.raw(227, T1, self.binary(227, 7, record, num(9)), 20, 2)
        self.gate(227, 229, 228)
        self.edge(228, (230,))
        self.edge(229, (230,))
        self.raw(230, T0, base, 112)
        tag = self.binary(230, 10, self.bits(230, first), num(3))
        nonnegative = self.mark("signed", self.compare(230, 38, target, NEG1))
        kind = self.value(230, "select", (), tag, num(0), nonnegative)
        self.edge(230, (260, 231), self.compare(230, 32, kind, num(3)))
        for block in (231, 260):
            for displacement in PAIR_FIELDS:
                self.raw(block, T0, base, displacement, 2)
            for displacement in SCALAR_FIELDS:
                self.raw(block, T0, base, displacement)

    def verify(self):
        record = self.walk()
        target = self.remap(self.key(record))
        self.body(record, target)
        chosen = {133, 157, 224, 227, 230, 231, 260}
        raw = [o for o in self.ops if len(o.args) >= 2 and o.args[1] in (T0, T1)]
        require(Counter(o.args[1] for o in raw) == {T0: 75, T1: 28}
                and all(o.name == "dx.op.rawBufferLoad.f32" for o in raw),
                "different raw site census")
        require(self.selected == [o.result for o in raw if o.block in chosen], "order or coverage mismatch")
        require([o.result for o in self.ops if len(o.args) >= 2 and o.args[1] == MASK]
                == [self.marks["mask2"], self.marks["mask131"]], "unexplained mask access")
        return dict(t0_sites=21, t1_sites=3, other_t0_sites=54, other_t1_sites=25,
                    mask_sites=2, common_tail_arms=[231, 260],
                    t0_pair_displacements=list(PAIR_FIELDS),
                    t0_scalar_displacements=[0, 96, 112, *SCALAR_FIELDS],
                    t1_scalar_displacements=[84, 16], t1_pair_displacements=[20],
                    per_completed_body=dict(t0_reads=12, t1_reads=3, raw_words=22))


def adversarial(w):
    """Bypass file hashes intentionally only for these in-memory negative controls."""
    faults = {}

    def edit(label, field, index, value):
        result = w.marks[label]
        op = w.defs[result]
        values = list(getattr(op, field))
        values[index] = value
        faults[label] = w.order[result], replace(op, **{field: tuple(values)})

    edit("column", "args", 1, num(28))
    edit("mask2", "args", 3, num(0))
    edit("mask131", "args", 5, num(0))
    edit("descending", "traits", 0, 35)
    edit("first_bit", "args", 0, num(33))
    edit("clear_bit", "traits", 0, 11)
    edit("watchdog131", "args", 1, num(4095))
    edit("watchdog133", "traits", 0, 37)
    edit("read133_84", "args", 1, T0)
    edit("read157_16", "args", 4, num(3, 2))
    edit("key", "args", 2, num(8))
    edit("mapped", "traits", 1, 164)
    edit("source", "args", 1, w.marks["mapped"])
    edit("stride", "args", 1, num(132))
    edit("signed", "traits", 0, 34)
    edit("read227_20", "args", 5, num(8))
    for b in (231, 260):
        edit(f"read{b}_56", "args", 2, w.defs[w.marks[f"read{b}_48"]].args[2])
        edit(f"read{b}_4", "args", 3, num(0))
    for label, (at, op) in faults.items():
        copy = w.ops.copy()
        require(copy[at] != op, "no-op mutation")
        copy[at] = op
        try:
            Witness(copy).verify()
        except ValueError:
            continue
        raise ValueError(f"accepted mutation {label}")
    return len(faults)


def archive(root):
    from blake3 import blake3

    pins = {name: hot.seen.checked(root/name, sha) for name, sha in hot.seen.PINS.items()}
    selection = json.loads(pins["selection.json"])["sources"]
    control = json.loads(hot.seen.checked(root/"layout-audit-01.json", hot.CONTROL_PROOF))
    prior = control["programs"][PROGRAM]["base"]
    study = json.loads(hot.seen.checked(root/"loops-audit-01.json", TRIAL_PROOF))
    require(study["control"] == hot.seen.PINS and study["control_proof"] == hot.CONTROL_PROOF,
            "mixed archive receipts")
    after = study["changes"][PROGRAM+".base"]
    arm = root/"loops-01"
    p = study["inputs"]
    trial = {name: hot.seen.checked(arm/name, p[name]) for name in ("layout.tsv", "settings.txt", "declined.txt")}
    hot.joint.sdk_log(hot.seen.checked(root/"loops-01.log", p["log"]).decode(), "observed_bindings")
    hot.settings(pins["adaptive-01/settings.txt"], trial["settings.txt"])
    key = (PROGRAM, "base")
    original = hot.manifest(pins["adaptive-01/layout.tsv"], selection)[key]
    revised = hot.manifest(trial["layout.tsv"], selection)[key]
    require(hot.transition(original, revised) == 2 and after["head"] == 2
            and after["adaptive_sha256"] == prior["module_sha256"], "wrong header transition")

    abis, sequences, proof, checks = [], [], [], []
    hashes = [after["adaptive_sha256"], after["trial_sha256"]]
    for folder, layout, fixed, expected in zip((root/"adaptive-01", arm), (original, revised),
                                                (0, 2), hashes, strict=True):
        data = hot.seen.checked(folder/(PROGRAM+".base.dxil"), expected)
        require(blake3(data).hexdigest() == layout["module"], "layout BLAKE3 mismatch")
        abi, raw = hot.module(data, layout, fixed)
        check_shape(layout, abi, fixed)
        sites, seq = hot.table_tokens(raw, layout, original, fixed)
        hot.site_check(sites, prior)
        abis.append((abi, sites))
        sequences.append(seq)
        witness = Witness(seq)
        proof.append(witness.verify())
        checks.append(adversarial(witness))
    require(abis[0] == abis[1] and proof[0] == proof[1]
            and hot.ordered_compare(*sequences) == after["schedule"] == "same",
            "mask walk, residual or ABI differs")
    return dict(
        schema="puffin-mask-walk-v1", program=PROGRAM, control_proof=hot.CONTROL_PROOF,
        trial_proof=TRIAL_PROOF, modules_sha256=hashes, negative_controls_rejected=checks,
        residual_operations=len(sequences[0]), group=[32, 1, 1], wave=32,
        root_dwords=[40, 42], b0_dwords=24, shift_word=1, t0_shift=28, t1_shift=26,
        mask=dict(slot=1, entry=6, reg=8, adaptive_word=10, loops_word=8,
                  xy="group.xy for legal dispatch IDs", z="0 for span, word+1 for mask",
                  span="0xffffffff bypass, low16 through high16 inclusive if ascending",
                  record_id="word*32+firstbitlow(mask), XOR clear", watchdogs=[4096, 4096]),
        raw=dict(slot=0, entries=[0, 27], adaptive_words=[2, 3], loops_space2_registers=[0, 1],
                 t1_stride=512, t0_stride=136, bias="(shift_word >> shift) & 12",
                 address="32-bit wrap. UMin(relative, 0x7fffffc0-bias)+bias except "
                         "t1+16 and t1+20 use UMin(relative+bias, 0x7fffffc0)",
                 gates="t1+84 low9 != 511 and t1+16 bits9..17 != 511",
                 remap="b128 space1 rows 9 then 10, compare .x, mapped .y on 173, "
                       "original key on 222, wave first at 223. No hit keeps key via 166.",
                 arm="260 iff signed index >= 0 and (asuint(t0+0)&3)==3, else 231",
                 **proof[0]),
        exclusions=[
            "Conditional address slice only. Intervening branches, lane participation and material tests "
            "including 156/160 and the two votes before 173 are external conditions.",
            "Does not model every read, such as the earlier t1+16 float3 or the t0+128 pair. "
            "Static sites on alternative paths do not execute together.",
            "No comparison of GPU results, synthetic shader implementation, timing or title inputs.",
        ])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("observed", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    data = (json.dumps(archive(args.observed), indent=2, sort_keys=True) + "\n").encode()
    if args.out:
        with args.out.open("xb") as file:
            file.write(data)
        print("SHA-256", sha256(data).hexdigest())
    else:
        sys.stdout.buffer.write(data)
