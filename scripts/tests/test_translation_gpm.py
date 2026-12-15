from datetime import datetime, timedelta, timezone
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_gpm import COLUMNS, METRICS, samples, summarize


class GpmTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = Path(folder.name) / "gpm.csv"
        self.start = datetime(2026, 12, 15)

    def rows(self, entries):
        def stamp(t):
            return (self.start.replace(tzinfo=timezone.utc) + timedelta(seconds=t)).isoformat()
        with self.path.open("w") as out:
            print(*COLUMNS, sep=",", file=out)
            for a, b, value in entries:
                print(stamp(a), stamp(b), 138000, 2880, *([value] * (len(METRICS) - 2)),
                      600, 2000, sep=",", file=out)
        return list(samples(self.path))

    def test_time_weighting_and_edges(self):
        rows = self.rows([(-0.1, 0.1, 100), (0.1, 0.3, 10), (0.3, 0.9, 30), (0.9, 1.1, 0)])
        result = summarize(rows, self.start, self.start + timedelta(seconds=1))
        self.assertEqual(result["weighted_mean"]["SM_OCCUPANCY"], 25)
        self.assertEqual(result["covered_seconds"], 0.8)
        self.assertEqual(result["uncovered_seconds"], 0.2)
        self.assertEqual(result["weighted_mean"]["PCIE_RX_PER_SEC"], 2000)

    def test_reject_incomplete_coverage(self):
        rows = self.rows([(0.1, 0.2, 10)])
        with self.assertRaisesRegex(ValueError, "does not span"):
            summarize(rows, self.start, self.start + timedelta(seconds=1))
        with self.assertRaisesRegex(ValueError, "no whole"):
            summarize(rows, self.start + timedelta(seconds=.11), self.start + timedelta(seconds=.19))

    def test_reject_corrupt_input(self):
        for value in (101, -1, "nan", "inf", ""):
            with self.subTest(value=value), self.assertRaises(ValueError):
                self.rows([(0, 1, value)])
        for start in (0.8, 1.2, 2):
            with self.subTest(start=start), self.assertRaisesRegex(ValueError, "non-contiguous"):
                self.rows([(0, 1, 10), (start, 2, 10)])


if __name__ == "__main__":
    unittest.main()
