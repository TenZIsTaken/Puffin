"""Invented SSA streams and module records only. No archived shaders required."""
from contextlib import redirect_stderr
from copy import deepcopy
from dataclasses import replace
from io import StringIO
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_selector as check
from translation_selector import Op, num


def branch(block, target):
    return Op(block, "term", (target,), (), None)


def prefix(base):
    return [
        Op(0, "dx.op.groupId.i32", (0, 32768, 4), (num(94), num(0)), base),
        Op(0, "binary", (10,), (num(31), base), base+1),
        Op(0, "binary", (0,), (base, num(2)), base+2),
    ]


def body(join, result, key):
    # Include a forward reference through a PHI on a backedge, an ordered
    # effect and additional consumers of both the key and the old result.
    return [
        Op(join, "binary", (11,), (result, key), result+1),
        branch(join, join+1),
        Op(join+1, "phi", (3, join, join+1), (result, result+3), result+2),
        Op(join+1, "binary", (0,), (result+2, num(1)), result+3),
        Op(join+1, "compare", (33,), (result+3, result+1), result+4),
        Op(join+1, "store", (3, 0), (("symbol", "scratch"), result+3), None),
        Op(join+1, "term", (join+1, join+2), (result+4,), None),
        Op(join+2, "term", (), (), None),
    ]


def source():
    ops = prefix(10)
    entries = []
    for i in range(26):
        # Case order is deliberately different from key order.
        b, label, cmp = 2*i, 25-i, 100+i
        ops.extend([
            Op(b, "compare", (33,), (num(label), 11), cmp),
            Op(b, "term", (b+2, b+1), (cmp,), None),
            branch(b+1, 53),
        ])
        entries.append(num(label*label+17))
    ops.extend([
        Op(52, "compare", (32,), (11, num(30)), 200),
        Op(52, "compare", (33,), (11, num(26)), 201),
        Op(52, "compare", (33,), (11, num(27)), 202),
        Op(52, "binary", (10,), (201, 202), 203),
        Op(52, "select", (), (num(22), num(55), 201), 204),
        Op(52, "select", (), (num(33), num(77), 200), 205),
        Op(52, "compare", (32,), (11, num(31)), 206),
        Op(52, "select", (), ((4, 3, (3,)), 205, 206), 207),
        Op(52, "select", (), (207, 204, 203), 208),
        branch(52, 53),
        Op(53, "phi", (3, *range(1, 52, 2), 52), (*entries, 208), 209),
    ])
    return ops + body(53, 209, 11)


def trial():
    return prefix(40) + [
        Op(0, "gep", (0, 5), (("symbol", check.NAME), num(0), 41), 43),
        Op(0, "load", (3, 3, 0), (43,), 44),
        branch(0, 1),
    ] + body(1, 44, 41)


def oracle():
    return tuple(i*i+17 for i in range(26)) + (55, 22, 77, 77, 33, 0xffffffff)


def changed(ops, i, **fields):
    out = list(ops)
    out[i] = replace(out[i], **fields)
    return out


def records(with_table):
    # Existing global and function, 32 synthetic literals, then a typed
    # resource in metadata. Inserts shift function and constant IDs.
    types = [(2, ()), (7, (1,)), (7, (8,)), (7, (32,)), (21, (0, 0))]
    names = ["scratch"]
    module = [(1, (1,)), (7, (3, 14, 0, 0, 3, 0))]
    pool = [(1, (3,))]+[(4, (2*i,)) for i in range(32)]
    if with_table:
        types.extend([(11, (32, 3)), (8, (5, 0)), (8, (3, 0))])
        names.append("puffin.select.0")
        module.append((7, (5, 3, 36, 3, 3, 0)))
        pool.extend([(1, (5,)), (7, tuple(range(3, 35)))])
    index = len(types)
    types.extend([(11, (80, 3)), (19, (88,)), (20, (0, index)), (8, (index+1, 0))])
    names.append("main")
    module.append((8, (4, 0, 0, 0)))
    pool.extend([(1, (index+2,)), (3, ())])
    return {
        8: module, 9: [], 10: [], 11: pool, 12: [],
        14: [(1, (i, *name.encode())) for i, name in enumerate(names)],
        15: [(2, (index+2, 36 if with_table else 34)), (2, (4, len(names)-1))],
        17: [(1, (len(types)-1,)), *types],
    }


class Selector(unittest.TestCase):
    def setUp(self):
        self.before = source()
        self.site = check.ladder(self.before)
        self.after = trial()

    def test_nonmonotone_decisions_default_arm_and_loop_edges(self):
        self.assertEqual(self.site.outputs, oracle())
        report = check.compare_ops(self.before, self.after, self.site, 5, oracle())
        self.assertEqual(report["keys_checked"], 32)
        self.assertEqual(report["original_blocks"]-report["trial_blocks"], 52)
        self.assertEqual(report["original_ops"]-report["trial_ops"], 86)
        self.assertEqual(report["result_uses"], 2)
        self.assertEqual(report["surviving_phi_edges"], 2)

    def test_all_table_mutations(self):
        for i in range(32):
            wrong = list(oracle())
            wrong[i] ^= 1
            with self.assertRaisesRegex(ValueError, "table differs"):
                check.compare_ops(self.before, self.after, self.site, 5, tuple(wrong))

    def test_mask_edges_external_and_effects(self):
        a, j = self.before, self.site.phi
        for invalid in (
            changed(a, 1, args=(num(63), 10)), changed(a, 1, traits=(10, 1)),
            changed(a, 3, args=(num(32), 11)), changed(a, 3, args=(num(24), 11)),
            changed(a, 4, traits=(1, 2)), changed(a, 5, traits=(0,)),
            changed(a, 6, args=(num(24), 10)), changed(a, 6, traits=(32,)),
            changed(a, j-3, name="dx.op.waveAnyTrue"),
            changed(a, j-3, args=(num(9), 500, 206)),
            changed(a, j-4, args=(10, num(31))),
            changed(a, j-7, args=(201, 11)),
            changed(a, j-6, args=(num(22), num(55), num(0))),
            changed(a, j-2, name="store"), changed(a, j-1, traits=(54,)),
            changed(a, j, traits=(3, 3, 1, *a[j].traits[3:])),
            changed(a, j, args=((3, 3, ()), *a[j].args[1:])),
            changed(a, j+1, args=(100, 11)),
            changed(a, -2, traits=(54, 2)),
            a[:5]+[Op(1, "load", (3, 3, 0), (11,), 300)]+a[5:],
        ):
            with self.assertRaises(ValueError):
                check.ladder(invalid)

    def test_every_operand_and_label_must_survive(self):
        a = self.after
        for invalid in (
            changed(a, 1, args=(num(15), 40)), changed(a, 2, traits=(2,)),
            changed(a, 3, traits=(1, 5)), changed(a, 3, traits=(0, 8)),
            changed(a, 3, args=(("symbol", "scratch"), num(0), 41)),
            changed(a, 3, args=(("symbol", check.NAME), num(1), 41)),
            changed(a, 3, args=(("symbol", check.NAME), num(0), 40)),
            changed(a, 4, traits=(3, 3, 1)), changed(a, 4, traits=(3, 2, 0)),
            changed(a, 4, args=(41,)), changed(a, 5, traits=(2,)),
            changed(a, 6, args=(41, 44)), changed(a, 6, args=(42, 41)),
            changed(a, 8, traits=(3, 2, 1)), changed(a, 8, args=(44, 44)),
            changed(a, 8, args=(44, 999)), changed(a, 8, args=(42, 47)),
            changed(a, -3, args=(("symbol", check.NAME), 47)),
            changed(a, -3, traits=(3, 1)), changed(a, -2, traits=(3, 2)),
            a[:-3]+a[-2:], a[:-3]+a[-3:]+a[-1:],
        ):
            with self.assertRaises(ValueError):
                check.compare_ops(self.before, invalid, self.site, 5, oracle())

    def test_internal_table_and_shifted_metadata(self):
        before, after = records(False), records(True)
        self.assertEqual(check.abi(before, after), (5, tuple(range(32))))
        for block, i, record in (
            (8, 1, (7, (3, 2, 0, 0, 3, 0))),
            (8, 2, (7, (5, 2, 36, 3, 3, 0))),
            (8, 2, (7, (5, 3, 36, 0, 3, 0))),
            (8, 2, (7, (5, 3, 36, 3, 4, 0))),
            (8, 2, (7, (5, 3, 36, 3, 3, 1))),
            (8, 3, (8, (4, 0, 1, 0))),
            (11, -3, (7, tuple(range(3, 34)))),
            (11, -2, (1, (8,))),
            (14, 1, (1, (1, *b"alternate"))),
            (15, 0, (2, (7, 36))), (15, 1, (2, (4, 1))),
            (17, 6, (11, (64, 3))), (17, 7, (8, (5, 3))),
            (17, 8, (8, (2, 0))), (17, -1, (8, (8, 0))),
        ):
            wrong = deepcopy(after)
            wrong[block][i] = record
            with self.assertRaises(ValueError):
                check.abi(before, wrong)

    def test_untrusted_control_or_missing_pair(self):
        with self.assertRaisesRegex(ValueError, "wrong adaptive control"):
            check.compare(next(iter(check.CONTROL)), b"wrong", b"")
        with patch.object(sys, "argv", ["selector", ".", "."]), redirect_stderr(StringIO()):
            with self.assertRaises(SystemExit):
                check.main()


if __name__ == "__main__":
    unittest.main()
