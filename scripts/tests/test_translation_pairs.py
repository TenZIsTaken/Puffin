from datetime import datetime, timedelta
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_pairs import check_order, paired, workload


class PairTests(unittest.TestCase):
    def test_weigh_only_whole_budgets(self):
        t = datetime(2026, 12, 15)
        lines = [f"{(t + timedelta(seconds=i*5)).isoformat()} frame budget frames={n} draws=600 "
                 "dropped=0 prep_us=100000 present_us=0 thin_wait_us=0 thin_inline_us=0 thin_sleep_us=0 "
                 "pso_wait_us=0 gpu_wait_us=0" for i, n in enumerate([1, 1, 200, 100, 1])]
        limits = (t + timedelta(seconds=1), t + timedelta(seconds=18))
        data = workload(lines, *limits)
        self.assertEqual(data["windows"], 2)
        self.assertEqual(data["draws_per_frame"], 4)
        self.assertAlmostEqual(data["prep_ms"], .66667)
        for bad in (lines[:-1], lines[:2] + lines[3:], lines[:3] + lines[2:]):
            with self.assertRaises(ValueError):
                workload(bad, *limits)
    def test_crossover_uses_candidate_minus_control(self):
        self.assertEqual(paired("ABBA", [100, 110, 90, 100])["delta"], [10, -10])
        self.assertEqual(paired("BAAB", [75, 100, 200, 150])["median_percent"], -25)
        self.assertEqual(paired("ABBABAAB", [3, 1, 3, 4, 9, 8, 10, 20])["delta"], [-2, -1, 1, 10])

    def test_incomplete_or_unbalanced_blocks_are_rejected(self):
        for order in ("AB", "", "AAAB", "ABAB", "ABBABABA", "BABB", "BAABAB"):
            with self.subTest(order=order), self.assertRaises(ValueError):
                check_order(order)
        with self.assertRaises(ValueError):
            paired("ABBA", [1, 2, 3])

    def test_missing_denominator(self):
        self.assertIsNone(paired("ABBA", [0, 4, 2, 4])["median_percent"])
