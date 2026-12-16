"""Synthetic differential checks for the pre-biased suffix ABI."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_pixel_biased as biased
from test_translation_pixel_projection import PLAN, LAYOUT, NO, program, mutate, num, vec, Op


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


SUBSET = biased.CommonPlan(8, 12, 100, ((128, 24), (130, 16)),
                           ((128, 0, 55, 24), (129, 1, 50, 16), (130, 0, 50, 16)))


def sparse(projected):
    # Keep t129 and its low-bit chain intact. Slot 1 entry 50 differs
    # from the projected slot 0 entry 50, which is t130 and suffix lane 1.
    ops = prebiased() if projected else dynamic()
    if not projected:
        ops = mutate(ops, 26, args=(num(217), vec(130, 130, 1, 0), num(130), NO))
        ops = mutate(ops, 18, args=(31, num(12)))
        pos = next(i for i, op in enumerate(ops) if op.result == 18)
        ops.insert(pos, Op(0, "binary", (8,), (14, num(2)), 31))
    return ops[:-1] + [
        Op(0, biased.fed.BIND, (), (num(217), vec(129, 129, 1, 0), num(129), NO), 32),
        Op(0, biased.fed.ANNOTATE, (), (num(216), 32, vec(11, 0)), 33),
        Op(0, "binary", (10,), (14, num(12)), 34),
        Op(0, biased.RAW+"f32", (), (num(139), 33, 34, (3, 3, ()), num(1, 2), num(4)), 35),
        Op(0, "store", (), (35,), None), ops[-1]]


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

    def test_sparse_rank_and_unselected_load_remain_distinct(self):
        a, b = sparse(False), sparse(True)
        result = biased.compare(a, b, LAYOUT, SUBSET)
        self.assertEqual(result["required_unbiased_end"], {128: 24, 130: 16})
        self.assertEqual(result["raw_loads"], 3)
        self.assertEqual(result["removed_bias_ops"], 4)
        for n, args in [(19, (10, num(4))),
                        (32, (num(217), vec(130, 130, 1, 0), num(130), NO)),
                        (33, (num(216), 32, vec(11, 1))),
                        (34, (14, num(4))),
                        (35, (num(139), 33, 34, (3, 3, ()), num(3, 2), num(4))),
                        (35, (num(139), 7, 10, (3, 3, ()), num(1, 2), num(4)))]:
            with self.subTest(result=n, args=args), self.assertRaises(ValueError):
                biased.compare(a, mutate(b, n, args=args), LAYOUT, SUBSET)
        with self.assertRaises(ValueError):
            biased.compare(mutate(a, 31, args=(14, num(4))), b, LAYOUT, SUBSET)

    def test_common_receipt_proves_selector_order_extent_and_coverage(self):
        rows = [f"biased-common {i:016x}+{10+i:016x} offset=8 suffix=12 heap=100 raw=128:24,130:16 "
                "selectors=128:0:55:24,129:1:50:16,130:0:50:16" for i in range(5)]
        log = "\n".join([*rows, "biased-common projection pairs=5 accepted=5",
                         "test result: ok. 1 passed; 0 failed;"])
        plans, skipped = biased.receipt(log, common=True)
        self.assertEqual(list(plans.values()), [SUBSET]*5)
        self.assertFalse(skipped)
        with self.assertRaises(ValueError):
            biased.receipt(log)
        for bad in [log.replace("129:1:50", "129:0:50"), log.replace("128:0:55", "128:1:55"),
                    log.replace("raw=128:24,130:16", "raw=130:16,128:24"),
                    log.replace("130:0:50:16", "130:0:50:20"),
                    log.replace("129:1:50", "127:1:50"), log.replace("heap=100", "heap=101", 1),
                    log.replace("accepted=5", "accepted=4"), log.replace(rows[1], rows[0]),
                    log.replace(rows[0], ""), log + "\nbiased projection pairs=5 accepted=5"]:
            with self.subTest(log=bad), self.assertRaises(ValueError):
                biased.receipt(bad, common=True)


if __name__ == "__main__":
    unittest.main()
