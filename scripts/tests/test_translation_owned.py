from datetime import datetime, timedelta
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_owned import collect


OWNED = ("owned staging totals before copy planning (LARP_SUBMIT_TIMINGS) frames=20 "
         "object=[1, 20, 3, 480, 0, 0, 0, 300] object_sizes=[500, 0, 0, 0] "
         "taken=[1, 40, 0, 0, 65496, 0, 0, 100] taken_sizes=[40, 0, 0, 0] "
         "object_sources=[1, 20, 4, 580, 2, 140]")
QUEUE = ("copy queue totals in heap, object, taken, pieces order (LARP_SUBMIT_TIMINGS) "
         "frames=20 lists=70 signals=50 dependencies=40 waits=35 copies=[120, 3, 1, 0] "
         "bytes=[7000, 400, 65536, 0]")


class OwnedTest(unittest.TestCase):
    def setUp(self):
        start = datetime(2026, 12, 15)
        self.first = start + timedelta(seconds=.2)
        self.last = start + timedelta(seconds=3.8)
        self.lines = []
        for second in range(5):
            stamp = (start + timedelta(seconds=second)).isoformat()
            self.lines.extend([f"{stamp}Z {OWNED}", f"{stamp}Z {QUEUE}"])

    def test_class_bytes_and_subsets(self):
        result = collect(self.lines, self.first, self.last)
        self.assertEqual(len(result["windows"]), 2)
        self.assertEqual(result["total"]["frames"], 40)
        self.assertEqual(result["total"]["taken_staged_bytes"], 131072)
        per = result["per_frame"]
        self.assertEqual(per["object_staged_bytes"], 25)
        self.assertEqual(per["object_emitted_bytes"], 20)
        self.assertEqual(per["object_source_submit_bytes"], 7)
        self.assertEqual(per["object_source_update_bytes"], 29)
        self.assertEqual(per["taken_snapshot_ns"], 5)

    def test_reject_misaligned_or_invalid_reports(self):
        for change in ("", self.lines[4].replace("frames=20", "frames=18"),
                       self.lines[4].replace("00:00:02", "00:00:01"),
                       self.lines[4].replace("[500,", "[490,"),
                       self.lines[4].replace(", 140]", "]")):
            with self.subTest(change=change), self.assertRaises(ValueError):
                collect(self.lines[:4] + [change] + self.lines[5:], self.first, self.last)
        with self.assertRaises(ValueError):
            collect(self.lines[:4] + self.lines[4:5] + self.lines[4:], self.first, self.last)


if __name__ == "__main__":
    unittest.main()
