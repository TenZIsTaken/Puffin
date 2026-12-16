"""Synthetic differential checks for the pre-biased suffix ABI."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_pixel_biased as biased
from test_translation_pixel_projection import PLAN, LAYOUT, program, mutate, num, Op


def prebiased():
    # Remove the two private packed-mask chains and both final byte adds,
    # retaining the constant operands and sharing the t128 displacement.
    result = [op for op in program(True) if op.result not in (15, 16, 18, 24, 28)]
    result = mutate(result, 17, args=(num(16), 10))
    result = mutate(result, 19, args=(11, num(4)))
    for n, at in [(25, 17), (29, 19), (30, 17)]:
        op = next(x for x in result if x.result == n)
        result = mutate(result, n, args=(*op.args[:2], at, *op.args[3:]))
    # The inherited MIN in this synthetic example also observes the old
    # address. Supply an independent, identical operand on both arms.
    return mutate(result, 20, args=(num(40), 14, num(50)))


def dynamic():
    return mutate(program(False), 20, args=(num(40), 14, num(50)))


class BiasedOffsets(unittest.TestCase):
    def test_only_bias_and_offset_replaced(self):
        got = biased.compare(dynamic(), prebiased(), LAYOUT, PLAN)
        self.assertEqual(got["raw_loads"], 3)
        self.assertEqual(got["removed_bias_ops"], 3)
        self.assertEqual(got["added_b0_rows"], 1)
        self.assertEqual(got["added_fields"], 2)
        with self.assertRaises(ValueError):
            biased.compare(dynamic(), program(True), LAYOUT, PLAN)
        with self.assertRaises(ValueError):
            biased.fed.compare(dynamic(), prebiased(), LAYOUT, PLAN)

    def test_rejects_aliases_different_words_and_double_bias(self):
        a = dynamic()
        b = prebiased()
        for n, args in [(17, (num(16), 11)), (17, (num(12), 10)), (19, (num(4), 11)),
                        (19, (14, 11)), (20, (num(40), 17, num(50))),
                        (8, (num(3), 14))]:
            with self.subTest(result=n, args=args), self.assertRaises(ValueError):
                biased.compare(a, mutate(b, n, args=args), LAYOUT, PLAN)
        with self.assertRaises(ValueError):
            biased.compare(program(False), prebiased(), LAYOUT, PLAN)

    def test_rejects_nondominating_or_loop_local_suffix(self):
        b = prebiased()
        before = [o for o in b if o.result is not None and o.result < 8]
        work = [replace(o, block=1) for o in b if o.result is None or o.result >= 8]
        graph = before + [Op(0, "term", (1,), (), None)] + work[:-1] + [
            Op(1, "term", (1, 2), (4,), None), Op(2, "term", (), (), None)]
        trace = biased.fed.Trace(graph, PLAN.width)
        with self.assertRaises(ValueError):
            biased.suffix(trace, PLAN)
        reordered = [o for o in b if o.result != 10] + [next(o for o in b if o.result == 10)]
        with self.assertRaises(ValueError):
            biased.compare(dynamic(), reordered, LAYOUT, PLAN)

    def test_separate_receipts(self):
        pair = "a"*16 + "+" + "b"*16
        log = "\n".join([f"biased {pair} offset=8 suffix=12 heap=100 raw=128:24,129:16",
                         "biased projection pairs=1 accepted=1",
                         "test result: ok. 1 passed; 0 failed;"])
        self.assertEqual(biased.receipt(log)[0][pair], PLAN)
        for bad in [log.replace("biased projection", "fed projection"),
                    log.replace("biased ", "projected "), log + "\nprojected unknown"]:
            with self.assertRaises(ValueError):
                biased.receipt(bad)


if __name__ == "__main__":
    unittest.main()
