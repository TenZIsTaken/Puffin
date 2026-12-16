"""Independent adversarial checks of the static t252 projection model."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_mesh_projection as p


def lit(n):
    return (4, 3, (2*n,))


def vector(*args):
    return (7, 8, tuple(map(lit, args)))


CB = "dx.op.cbufferLoadLegacy.i32"
RAW = "dx.op.rawBufferLoad.i32"
CREATE = "dx.op.createHandleFromBinding"
ANNOTATE = "dx.op.annotateHandle"
KEY = (2, 9)
LAYOUT = p.Layout(9, 4, 1, ((0, 2, "Table", 0), (1, 0, p.ZERO, 0),
                            (2, 4, "Constants", 0), (3, 2, p.INDEXED, 0)))


def program(count=9):
    ops = [
        p.Op(0, CREATE, (), (lit(217), vector(0, 0, 0, 2), lit(0), lit(0)), 1),
        p.Op(0, ANNOTATE, (), (lit(216), 1, vector(13, 16)), 2),
        p.Op(0, CB, (), (lit(59), 2, lit(0)), 3),
        p.Op(0, "extract", (1,), (3,), 4),
        p.Op(0, CB, (), (lit(59), 2, 4), 5),
        p.Op(0, "extract", (0,), (5,), 6),
        p.Op(0, CREATE, (), (lit(217), vector(252, 252, 1, 0), lit(252), lit(0)), 7),
        p.Op(0, ANNOTATE, (), (lit(216), 7, vector(11, 0)), 8),
        p.Op(0, "term", (1,), (), None),
    ]
    for i in range(count):
        r = i * 5 + 9
        ops.extend([
            p.Op(1, "binary", (8,), (6, lit(5)), r),
            p.Op(1, "binary", (7,), (r, lit(2)), r+1),
            p.Op(1, "binary", (0,), (r+1, lit(36)), r+2),
            p.Op(1, RAW, (), (lit(139), 8, r+2, (3, 3, ()), lit(1), lit(4)), r+3),
            p.Op(1, "extract", (0,), (r+3,), r+4),
            p.Op(1, "store", (), (lit(i), r+4), None),
        ])
    return ops + [p.Op(1, "term", (), (), None)]


def changed(ops, id_, **fields):
    return [replace(o, **fields) if o.result == id_ else o for o in ops]


class MeshProjection(unittest.TestCase):
    def test_finalized_mirror_only_preserves_every_bit(self):
        data = [0, 0x80000000, 0x30001234, 0x213579bd, 0xffffffff]
        for offset in (0, 4, (1 << 25) - 4):
            for i, expected in enumerate(data):
                self.assertEqual(p.placed(offset, i, offset + 20, len(data), data), expected)
        for args in [(1, 0, 24, 5, data), (1 << 25, 0, 1 << 28, 5, data),
                     (0, -1, 20, 5, data), (0, 5, 20, 5, data),
                     (0, 0, 19, 5, data), (0, 0, 20, 4, data),
                     (0, 0, 20, 5, None), (0, 0, 4, 1, [1 << 32])]:
            with self.subTest(args=args), self.assertRaises(ValueError):
                p.placed(*args)

    def test_dense_layout_and_rounded_increment(self):
        self.assertEqual(LAYOUT.cost(1), 13)
        self.assertEqual(LAYOUT.cost(4), 13)
        shorter = replace(LAYOUT, users=LAYOUT.users[:2] + ((2, 2, p.INDEXED, 256),))
        self.assertEqual(shorter.cost(1), 9)
        self.assertEqual(shorter.cost(2), 13)
        for row in [(2, 2, "Table", 0), (2, 1, "Table", 1), (1, 4, "Constants", 0),
                    (2, 0, p.ZERO, 0), (2, 0, p.INDEXED, 1)]:
            with self.subTest(row=row), self.assertRaises(ValueError):
                replace(LAYOUT, users=LAYOUT.users[:2] + (row, LAYOUT.users[3]))
        with self.assertRaises(ValueError):
            replace(LAYOUT, indexed=0)
        with self.assertRaises(ValueError):
            replace(LAYOUT, root=29)

    def test_dynamic_validated_suffix_preserves_effects(self):
        ops = program()
        s = p.Scan(ops, LAYOUT)
        self.assertEqual((s.raw, len(s.sites[KEY])), (9, 9))
        new, raw, cb, helpers = p.rewrite(s, [KEY], "site")
        self.assertEqual((raw, cb, helpers), (9, 9, 27))
        nodes = {o.result: o for o in new}
        self.assertFalse(any(o.name == RAW for o in new))
        effects = [o for o in new if o.name == "store"]
        self.assertEqual([o.args[0] for o in effects], list(map(lit, range(9))))
        for effect in effects:
            ex = nodes[effect.args[1]]
            row = nodes[ex.args[0]]
            add = nodes[row.args[2]]
            self.assertEqual((ex.name, ex.traits, row.name, row.args[:2]),
                             ("extract", (0,), CB, (lit(59), 2)))
            self.assertEqual((add.traits, add.args), ((0,), (lit(1), 4)))
        self.assertEqual([o for o in new if o.name == "term"], [o for o in ops if o.name == "term"])
        self.assertEqual(p.model(s)["trials"][1]["refused"], [])

    def test_overlay_needs_single_exclusive_base(self):
        ops = program()
        s = p.Scan(ops, LAYOUT)
        self.assertTrue(p.sole_base(s, KEY))
        self.assertEqual(p.rewrite(s, [KEY], "overlay")[1:3], (9, 0))
        extra = p.Op(1, "store", (), (lit(7), 10), None)
        s = p.Scan(ops[:-1] + [extra, ops[-1]], LAYOUT)
        self.assertFalse(p.sole_base(s, KEY))
        new = p.rewrite(s, [KEY], "site")[0]
        self.assertTrue(all(x in {o.result for o in new} for x in (9, 10)))
        with self.assertRaises(ValueError):
            p.rewrite(s, [KEY], "overlay")
        extra = p.Op(0, "extract", (0,), (5,), 500)
        s = p.Scan(ops[:8] + [extra] + ops[8:], LAYOUT)
        self.assertFalse(p.sole_base(s, KEY))

    def test_unproven_mixed_addressing_declines_whole_trial(self):
        ops = program()
        for id_, args in [(11, (10, 4)), (11, (10, lit(4*p.LIST_MOST))), (11, (10, lit(7))),
                          (9, (6, lit(4))), (10, (9, lit(1))), (9, (4, lit(5)))]:
            s = p.Scan(changed(ops, id_, args=args), LAYOUT)
            with self.subTest(id_=id_, args=args):
                self.assertEqual(len(s.sites[KEY]), 8)
                self.assertEqual(p.model(s)["trials"], [])
                with self.assertRaises(ValueError):
                    p.rewrite(s, [KEY], "site")

    def test_no_status_or_unproved_binding(self):
        ops = program()
        for row in (p.Op(0, CREATE, (), (lit(217), vector(200, 260, 1, 0), lit(200), lit(0)), 55),
                    p.Op(0, "extract", (0,), (3,), 55), p.Op(0, "store", (), (lit(0), 5), None)):
            with self.subTest(row=row), self.assertRaises(ValueError):
                p.Scan(ops[:8] + [row] + ops[8:], LAYOUT)
        self.assertFalse(p.Scan(changed(ops, 13, traits=(4,)), LAYOUT).eligible)
        raw = next(o for o in ops if o.result == 12)
        for pos, value in ((3, lit(0)), (3, (3, 2, ())), (4, lit(2)), (5, lit(8))):
            args = list(raw.args)
            args[pos] = value
            with self.subTest(pos=pos, value=value):
                self.assertFalse(p.Scan(changed(ops, 12, args=tuple(args)), LAYOUT).eligible)
        args = (*raw.args[:4], lit(3), lit(4))
        s = p.Scan(changed(ops, 12, args=args), LAYOUT)
        self.assertTrue(s.eligible)
        self.assertEqual(s.excluded, {"non_scalar": 1})
        self.assertIn(replace(raw, args=args), p.rewrite(s, [KEY], "site")[0])

    def test_pressure_and_budget_veto(self):
        before = dict(peak=15, tail_live=[10, 8])
        after = dict(peak=16, tail_live=[9, 9])
        self.assertEqual(p.screen(before, after, 8, 8, 28, 1), ["peak", "loop_tail"])
        self.assertEqual(p.screen(before, before, 7, 8, 29, 0),
                         ["few_sites", "instruction_cost", "root_budget"])
        self.assertFalse(p.Scan(program(p.MAX_READS+1), LAYOUT).eligible)

    def test_residual_rejects_width_dynamic_row_component_effects_and_flow(self):
        scan = p.Scan(program(), LAYOUT)
        ops, *_ = p.rewrite(scan, [KEY], "site")
        widened = changed(ops, 2, args=(lit(216), 1, vector(13, 32)))
        self.assertEqual(p.compare_ops(scan, [KEY], 8, widened), 9)
        add = next(o for o in widened if o.name == "binary")
        cb = next(o for o in widened if o.block == 1 and o.name == CB)
        lane = next(o for o in widened if o.block == 1 and o.name == "extract")
        first_effect = next(i for i, o in enumerate(widened) if o.name == "store")
        branch = next(i for i, o in enumerate(widened) if o.name == "term")
        def patch(i, **kw):
            return widened[:i] + [replace(widened[i], **kw)] + widened[i+1:]
        for ops in (
            changed(widened, 2, args=(lit(216), 1, vector(13, 16))),
            changed(widened, add.result, args=(lit(1), lit(0))),
            changed(widened, cb.result, args=(lit(59), 2, lit(1))),
            changed(widened, lane.result, traits=(1,)),
            patch(first_effect, args=(lit(0), 4)),
            patch(branch, traits=(0,)),
            widened[:-1],
        ):
            with self.assertRaises(ValueError):
                p.compare_ops(scan, [KEY], 8, ops)
        with self.assertRaises(ValueError):
            p.compare_ops(scan, [KEY], 12, widened)

    def test_b0_descriptor_width_is_the_only_type_exception(self):
        def sample(array, size, alias=False, reg=0):
            ptr = (3, 6, ())
            b0 = (lit(0), ptr, "", lit(0), lit(reg), lit(1), lit(size), None)
            meta = ({"dx.resources": (None, None, (b0,), None)}, ())
            types = [(2, ())]*3 + [(7, (32,)), (11, (array, 3)), (19, tuple(b"UserData")),
                                    (20, (0, 4)), (8, (5, 0))]
            if alias:
                types.append((8, (4, 0)))
            return p.dx.Stage([], [], {}, (), ((), (), meta, (), types, ()))
        normal = p.width_abi(sample(4, 16), 4)
        self.assertEqual(normal, p.width_abi(sample(8, 32), 8))
        for bad in [sample(4, 32), sample(8, 16), sample(8, 32, True), sample(8, 32, reg=1)]:
            with self.assertRaises(ValueError):
                p.width_abi(bad, 8)

    def test_sdk_receipt_rejects_missing_duplicate_and_repeated_keys(self):
        a, b, c = p.dx.EXPECTED
        log = (f"sibling {a} width=8 entries=[(2, 9)]\n"
               f"declined {b}\ndeclined {c}\ntest result: ok. 1 passed; 0 failed;")
        self.assertEqual(p.sibling_status(log)[a], ([KEY], 8))
        for bad in (log.replace("ok.", "FAILED."), log.replace(f"declined {b}", ""),
                    log + f"\ndeclined {a}", log.replace("[(2, 9)]", "[(2, 9), (2, 9)]")):
            with self.assertRaises(ValueError):
                p.sibling_status(bad)
