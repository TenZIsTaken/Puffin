from datetime import datetime, timedelta
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_uploads import collect


PLAN = "large sharded plans: example batches=8 original=100 selected=45 original_bytes=1000 selected_bytes=1100"
QUEUE = ("copy queue totals in heap, object, taken, pieces order (LARP_SUBMIT_TIMINGS) "
         "frames=50 lists=100 signals=75 dependencies=50 waits=38 copies=[300, 7, 1, 3] bytes=[4000, 400, 40, 4]")


class UploadTest(unittest.TestCase):
    def setUp(self):
        start = datetime(2026, 12, 15)
        self.first = start + timedelta(seconds=.4)
        self.last = start + timedelta(seconds=3.75)
        self.lines = []
        for i in range(5):
            stamp = start + timedelta(seconds=i)
            self.lines.extend([f"{stamp.isoformat()}Z {PLAN}", f"{stamp.isoformat()}Z {QUEUE}"])

    def test_complete_seconds_and_counts(self):
        data = collect(self.lines, self.first, self.last, True)
        self.assertEqual(data["total"]["frames"], 100)
        self.assertEqual(data["total"]["selected"], 90)
        self.assertEqual(data["per_frame"]["waits"], 0.76)
        self.assertEqual(data["per_frame"]["heap_copies"], 6)
        self.assertAlmostEqual(data["block_change_pct"], -55)
        self.assertAlmostEqual(data["gap_byte_change_pct"], 10)

    def test_reject_bad_pairs_edges_and_order(self):
        for remove in ([0, 1], [4], [4, 5], [8, 9]):
            lines = [s for i, s in enumerate(self.lines) if i not in remove]
            with self.assertRaises(ValueError):
                collect(lines, self.first, self.last, True)
        with self.assertRaises(ValueError):
            collect(self.lines[::-1], self.first, self.last, True)

    def test_control_can_omit_plans(self):
        data = collect(self.lines[1::2], self.first, self.last, False)
        self.assertEqual(data["total"]["frames"], 100)
        self.assertNotIn("block_change_pct", data)


if __name__ == "__main__":
    unittest.main()
