"""Synthetic mutation checks for the mesh-column comparison. No compiler or device."""
from collections import Counter
from dataclasses import replace
from pathlib import Path
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_mesh_link_audit as a


def pair(link):
    pos = a.Element("SV_Position", 0, 0, 0, 4, 3, 9, 4, 15)
    attr = a.Element("COLOR", 3, 1, 0, 3 if link else 4, 0, 9, 2, 7 if link else 15)
    aux = a.Element("TEXCOORD", 4, 2, 0, 1, 0, 9, 1, 1)
    front = a.Element("SV_IsFrontFace", 0, 2, 1, 1, 13, 1, 1, 1)
    rows = [pos, attr] + ([] if link else [aux])
    inputs = [replace(pos, used=11), replace(attr, used=7 if link else 11)]
    if not link:
        inputs.append(replace(aux, used=0))
    inputs.append(front)
    zero, one = (4, 1, (0,)), (4, 1, (2,))
    retained = [a.Op(0, "binary", (2,), (zero, one), 2), a.Op(0, "binary", (3,), (one, one), 3)]
    ops = list(reversed(retained)) if link else retained.copy()
    if not link:
        ops += [a.Op(0, "binary", (4,), (3, 2), 4), a.Op(0, "cast", (1,), (4,), 5)]
    store = "dx.op.storeVertexOutput.f32"
    reads = Counter()
    exports = Counter()
    ps = []
    for e in rows:
        for c in range(e.width):
            key = (*e.key, c)
            exports[key] += 1
            orig = 3 if link and key == ("COLOR", 3, 2) else c
            drop = e is aux or (e is attr and orig == 2)
            src = 5 if drop else (2 if orig % 2 else 3)
            ops.append(a.Op(0, store, (), (one, ("slot", *key), zero, src, zero), None))
            if not drop and (e is not pos or c != 2):
                reads[key] += 1
                ps.append(a.Op(0, "dx.op.loadInput.f32", (), (one, ("slot", *key), zero), 10 + len(ps)))
    end = a.Op(0, "term", (), (), None)
    ops.append(end)
    ps.append(end)
    deps = (1, 1, 0, 1, 4, 2, 8, 0, 0, 3, 0, 0) if link else (1, 1, 0, 1, 4, 2, 0, 8, 0, 3, 0, 0)
    return a.Stage(rows, ops, exports, (), ("mesh",)), a.Stage(inputs, ps, reads, deps, ("pixel",))


class LinkAudit(unittest.TestCase):
    expected = {("COLOR", 3, 2), ("TEXCOORD", 4, 0)}

    def check(self, stages):
        return a.compare(pair(False), stages, self.expected)

    def test_drop_interior_and_whole_keep_system_and_packed_neighbor(self):
        result = self.check(pair(True))
        self.assertEqual(result["ms"]["pure_producers_removed"], {"cast": 1, "binary": 1})
        self.assertEqual(result["mesh_output_bytes_before"] - result["mesh_output_bytes_after"], 1024)
        self.assertEqual(set(result["removed"]), self.expected)

    def test_reject_changed_mask_or_dependency_or_abi(self):
        for field in ({"used": 6}, {"row": 2}, {"col": 1}, {"interp": 1}, {"component": 5}):
            stages = pair(True)
            p = stages[1]
            p.rows[1] = replace(p.rows[1], **field)
            with self.subTest(field=field), self.assertRaises(ValueError):
                self.check(stages)
        m, p = pair(True)
        with self.assertRaises(ValueError):
            self.check((m, replace(p, deps=(0,)*12)))
        with self.assertRaises(ValueError):
            self.check((replace(m, abi=("other",)), p))
        with self.assertRaises(ValueError):
            self.check((replace(m, rows=m.rows[1:]), p))

    def test_reject_swapped_inputs_or_outputs(self):
        for stage in (0, 1):
            stages = pair(True)
            ops = stages[stage].ops
            ops[-2], ops[-3] = ops[-3], ops[-2]
            with self.subTest(stage=stage), self.assertRaises(ValueError):
                self.check(stages)

    def test_reject_arithmetic_or_effect_change(self):
        for change in ({"block": 1}, {"name": "cast"}, {"traits": (2,)}, {"result": 2}):
            stages = pair(True)
            m = stages[0]
            m.ops[0] = replace(m.ops[0], **change)
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.check(stages)
        for name in ("dx.op.barrier", "dx.op.discard", "dx.op.rawBufferLoad.i32", "binary"):
            stages = pair(True)
            m = stages[0]
            m.ops.insert(1, a.Op(0, name, (), (), 51))
            with self.subTest(name=name), self.assertRaises(ValueError):
                self.check(stages)

    def test_renumbering_and_phi_backedges(self):
        def body(x, y):
            return [a.Op(0, "term", (1,), (), None),
                    a.Op(1, "phi", (2, 0, 1), ((4, 1, (2,)), y), x),
                    a.Op(1, "binary", (0,), (x, x), y),
                    a.Op(1, "term", (1, 2), (y,), None),
                    a.Op(2, "term", (), (), None)]
        before, after = body(8, 9), body(11, 12)
        self.assertEqual(a.check_trace(before, after, {}, set()), {})
        for change in ({"traits": (2, 1, 0)}, {"args": ((4, 1, (0,)), 12)}, {"args": ((4, 1, (2,)), 11)}):
            mutated = after.copy()
            mutated[1] = replace(mutated[1], **change)
            with self.subTest(change=change), self.assertRaises(ValueError):
                a.check_trace(before, mutated, {}, set())

    def test_instruction_reader_checks_usage_and_kind(self):
        e = a.Element("TEXCOORD", 5, 4, 2, 2, 0, 9, 2, 2)
        values = {0: ("symbol", "dx.op.loadInput.f32"), 1: (4, 1, (8,)),
                  2: (4, 1, (0,)), 3: (4, 2, (2,)), 4: (3, 1, ())}
        types = [(21, (0, 1, 1, 1, 1, 2, 1)), (7, (32,)), (7, (8,))]
        call = (0, 32768, 0, 5, 4, 3, 3, 2, 1)
        rec = {12: [(1, (1,)), (34, call), (10, ())]}
        _, sites = a.instructions(rec, types, values, [e], False)
        self.assertEqual(sites, {("TEXCOORD", 5, 1): 1})
        for used in (0, 1, 3):
            with self.assertRaises(ValueError):
                a.instructions(rec, types, values, [replace(e, used=used)], False)
        values[0] = ("symbol", "dx.op.attributeAtVertex.f32")
        with self.assertRaises(ValueError):
            a.instructions(rec, types, values, [e], False)

    def test_drop_only_last_integer_output_declaration(self):
        symbol = "dx.op.storeVertexOutput.i32"
        proto = (632, 0, 1, 0, 2)
        barrier = ("dx.op.barrier", (671, 0, 1, 0, 4))
        m, _ = pair(False)
        slots = [op for op in m.ops if op.name.startswith("dx.op.storeVertexOutput.")]
        call = replace(slots[-1], name=symbol, traits=(0, 32768, 632))

        def stage(ops, funcs):
            return replace(m, ops=ops, abi=("flags", "psv", "meta", ("globals", funcs), "types", []))

        old = stage([call], ((symbol, proto), barrier))
        new = stage([], (barrier,))
        self.assertEqual(a.check_abi(old, new, self.expected), symbol)
        for bad in (stage([], ()), stage([call], (barrier,)), stage([], (("dx.op.barrier", proto),))):
            with self.assertRaises(ValueError):
                a.check_abi(old, bad, self.expected)
        with self.assertRaises(ValueError):
            a.check_abi(old, new, set())
        with self.assertRaises(ValueError):
            a.check_abi(stage([call], ((symbol, (631, 0, 1, 0, 2)), barrier)), new, self.expected)

    def test_adjacent_export_regions_require_identical_lane_predicate(self):
        first, second, third = (x for x in pair(False)[0].ops if x.name.startswith("dx.op.storeVertexOutput")
                                and x.args[1][1:] in [("SV_Position", 0, i) for i in range(3)])
        first, second = replace(first, block=1), replace(second, block=1)
        third = replace(third, block=4)
        define = [a.Op(0, "compare", (36,), ((4, 1, (0,)), (4, 1, (2,))), 2),
                  a.Op(0, "term", (1, 2), (2,), None)]
        # Three stores in the original order. Only the middle one changes block.
        left = define + [first, second, a.Op(1, "term", (2,), (), None),
                         a.Op(2, "term", (4, 3), (2,), None), a.Op(3, "term", (5,), (), None),
                         third, a.Op(4, "term", (5,), (), None), a.Op(5, "term", (), (), None)]
        left = [replace(x, args=x.args[:3] + (2, 2)) if x.name.startswith("dx.op.storeVertexOutput") else x
                for x in left]
        right = left[:3] + left[4:7] + [replace(left[3], block=4)] + left[7:]
        old, f = a.export_regions(left)
        new, g = a.export_regions(right)
        self.assertEqual((f, g), ([(1, 4, 1)], [(1, 4, 2)]))
        self.assertEqual(old, new)
        slots = {x.args[1][1:]: x.args[1][1:] for x in old if x.name.startswith("dx.op.storeVertexOutput")}
        self.assertEqual(a.check_trace(old, new, slots, set()), {})
        for i, change in [(0, {"traits": (35,)}), (4, {"args": (3,)}), (4, {"traits": (3, 4)}),
                          (5, {"traits": (4,)}), (6, {"name": "dx.op.barrier"}),
                          (6, {"args": (*right[6].args[:-1], 89)})]:
            changed = right.copy()
            changed[i] = replace(changed[i], **change)
            with self.subTest(change=change):
                self.assertEqual(a.export_regions(changed)[1], [])
        swapped = right.copy()
        swapped[6], swapped[7] = swapped[7], swapped[6]
        with self.assertRaises(ValueError):
            a.check_trace(old, a.export_regions(swapped)[0], slots, set())

    def test_record_bounds_and_abbreviations(self):
        # Single unaffiliated module VERSION 1 record with an END_BLOCK.
        raw = b"BC\xc0\xde" + struct.pack("<III", 1 | (8 << 2) | (3 << 10), 1, 3 | 8 | 512 | 32768)
        self.assertEqual(a.records(raw)[8], [(1, (1,))])
        for bad in (raw[1:], raw[:-1], raw + bytes(4), raw[:-4] + bytes((2, 0, 0, 0))):
            with self.assertRaises(ValueError):
                a.records(bad)

    def test_wrong_physical_usage(self):
        e = a.Element("TEXCOORD", 7, 6, 2, 2, 0, 9, 2, 1)
        raw = struct.pack("<8IBBHI", 1, 8, 0, 40, 7, 0, 3, 6, 12, 4, 0, 0) + b"TEXCOORD\0"
        a.check_signature(raw, [e], True)
        for offset in (8, 16, 20, 24, 28, 32, 33, 34, 36, 40):
            bad = bytearray(raw)
            bad[offset] ^= 1
            with self.assertRaises(ValueError):
                a.check_signature(bad, [e], True)


if __name__ == "__main__":
    unittest.main()
