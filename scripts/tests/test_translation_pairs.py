from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_pairs import check_order, paired


class PairTests(unittest.TestCase):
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
