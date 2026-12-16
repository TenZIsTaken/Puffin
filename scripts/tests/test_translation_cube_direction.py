"""False, true, poison and exact float identities in isolated cube decoders."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_cube_direction as audit
from translation_mesh_link_audit import Op


def fixture(direct):
    # Three synthetic coordinate tokens per face. All native face
    # expressions are intentionally different from the decoder shape.
    ops = []
    def emit(kind, args, traits=()):
        n = len(ops)+32
        ops.append(Op(1, kind, traits, tuple(args), n))
        return n

    def tree(out):
        pairs = [emit("select", (out[2*i+1], out[2*i], i)) for i in range(3)]
        xy = emit("select", (pairs[1], pairs[0], 3))
        return emit("select", (pairs[2], xy, 4))

    if not direct:
        face = emit("cast", (tree(audit.FACES),), (3, 3))
        eq = [emit("compare", (face, (4, 3, (v*2,))), (32,)) for v in range(1, 6)]
    results = []
    for k in range(3):
        leaves = [5+i+6*k for i in range(6)]
        if direct:
            out = tree(leaves)
        else:
            out = leaves[0]
            for leaf, predicate in zip(leaves[1:], eq):
                out = emit("select", (leaf, out, predicate))
        results.append(out)
    return ops, results


def compare(x, y):
    ids = {k: k for k in range(23)}
    return audit.truth_table(x, y, list(range(5)), ids, ids)


class Cube(unittest.TestCase):
    def test_all_combinations(self):
        counts = compare(fixture(False), fixture(True))
        self.assertEqual(sum(counts.values()), 243)
        self.assertEqual(counts[(None,)*3], 153)
        self.assertEqual(len(counts), 7)

    def test_axis_swaps(self):
        for n in range(15):
            y = fixture(True)
            op = y[0][n]
            a, b, p = op.args
            y[0][n] = replace(op, args=(b, a, p))
            with self.assertRaises(ValueError):
                compare(fixture(False), y)

    def test_sign_elision_with_equal_arms_still_matters(self):
        x = fixture(True)
        a, _, p = x[0][0].args
        x[0][0] = replace(x[0][0], args=(a, a, p))
        y = fixture(True)
        y[0][0] = replace(y[0][0], args=(a, a, 1))
        with self.assertRaisesRegex(ValueError, "direction differs"):
            compare(x, y)

    def test_float_bits_preserved(self):
        x, y = fixture(True), fixture(True)
        for fixture_, raw in ((x, 0), (y, 1 << 31)):
            op = fixture_[0][0]
            fixture_[0][0] = replace(op, args=((6, 4, (raw,)), *op.args[1:]))
        with self.assertRaisesRegex(ValueError, "direction differs"):
            compare(x, y)

    def test_refuse_unknown_instruction_or_operand(self):
        for change in [dict(name="store"), dict(traits=(31,)), dict(args=(5, 9, 66))]:
            y = fixture(True)
            y[0][0] = replace(y[0][0], **change)
            with self.assertRaises(ValueError):
                compare(fixture(False), y)

    def test_wrong_cast(self):
        x = fixture(False)
        x[0][5] = replace(x[0][5], traits=(3, 4))
        with self.assertRaises(ValueError):
            compare(x, fixture(True))


if __name__ == "__main__":
    unittest.main()
