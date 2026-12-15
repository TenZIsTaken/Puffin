from datetime import datetime, timedelta
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_uploads import collect


PLAN = "large sharded plans: example batches=8 original=100 selected=45 original_bytes=1000 selected_bytes=1100"
ANNOUNCE = ("heap announcement totals (LARP_SUBMIT_TIMINGS) frames=50 "
            "counts=[1, 2, 3, 4, 5, 6, 7, 8, 9] bytes=[100, 200, 300, 400, 500, 600, 700, 800, 900] "
            "refused=2 dropped=1 faults=3")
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

    def with_announcements(self):
        lines = []
        for plan, queue in zip(self.lines[::2], self.lines[1::2]):
            lines.extend((plan, queue.replace(QUEUE, ANNOUNCE), queue))
        return lines

    def test_announcements_weighted_by_frames_independent_of_copies(self):
        lines = self.with_announcements()
        for i in (7, 8):
            lines[i] = lines[i].replace("frames=50", "frames=30")
        data = collect(lines, self.first, self.last, True, True)
        self.assertEqual(data["total"]["frames"], 80)
        self.assertEqual(data["total"]["announced_count"], 90)
        self.assertEqual(data["total"]["announced_bytes"], 9000)
        self.assertEqual(data["total"]["heap_bytes"], 8000)
        self.assertEqual(data["per_frame"]["announced_write_back_count"], 2 / 80)
        self.assertEqual(data["per_frame"]["announced_instance_lists_bytes"], 1600 / 80)
        self.assertEqual(data["per_frame"]["announced_layer_bytes"], 1800 / 80)
        self.assertEqual(data["per_frame"]["announcement_refused"], 4 / 80)
        self.assertEqual(data["per_frame"]["announcement_dropped"], 2 / 80)
        self.assertEqual(data["per_frame"]["announcement_faults"], 6 / 80)
        self.assertEqual(data["windows"][0]["announced_transient_retired_count"], 5)
        self.assertEqual(data["windows"][1]["announced_material_bytes"], 600)
        self.assertNotIn("announced_bytes", collect(lines, self.first, self.last, True)["total"])

    def test_require_matching_announcements_in_complete_windows_only(self):
        lines = self.with_announcements()
        event = lines[7]
        for replacement in ([], [event, event], [event.replace("00:00:02", "00:00:01")],
                            [event.replace("frames=50", "frames=40")], [event.replace(", 9]", "]")],
                            [event.replace("900]", "900, 1000]")], [event.replace("faults=3", "")]):
            with self.subTest(replacement=replacement), self.assertRaises(ValueError):
                collect(lines[:7] + replacement + lines[8:], self.first, self.last, False, True)
        selected = [line for i, line in enumerate(lines) if i % 3 and i not in (1, 4, 13)]
        self.assertEqual(collect(selected, self.first, self.last, False, True)["total"]["frames"], 100)


if __name__ == "__main__":
    unittest.main()
