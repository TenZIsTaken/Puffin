from datetime import datetime, timedelta
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_shots import check_display, cover, frames_at, prepare


class ShotSelectionTests(unittest.TestCase):
    def test_reject_focus_loss_and_manual_invalidation(self):
        start = datetime(2026, 12, 15)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            monitor = root / "monitor.jsonl"
            good = '["2026-12-15T00:00:00+00:00", [[1, 0, 0, 3840, 2160, true]]]\n'
            bad = good.replace("00:00:00", "00:00:05").replace("true", "false")
            monitor.write_text(good + bad)
            check_display(root, start, start + timedelta(seconds=4))
            with self.assertRaisesRegex(ValueError, "focus"):
                check_display(root, start, start + timedelta(seconds=6))
            (root / "INVALID.txt").touch()
            with self.assertRaisesRegex(ValueError, "operator"):
                prepare(root, None, None, None)

    def test_requires_single_bounded_contiguous_burst(self):
        event = datetime(2026, 12, 15)
        images = {n: (None, event + timedelta(seconds=.4)) for n in (1024, 1101, 1102, 1103, 1104)}
        self.assertEqual(list(frames_at(images, event, 4)), [1101, 1102, 1103, 1104])
        images[1105] = None, event + timedelta(seconds=1)
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            frames_at(images, event, 4)
        images[1102] = None, event + timedelta(seconds=2)
        with self.assertRaisesRegex(ValueError, "missing"):
            frames_at(images, event, 4)

    def test_meter_requires_complete_brackets(self):
        records = [(t, t) for t in range(10)]
        self.assertEqual(cover(records, 2.5, 4.5), records[2:6])
        for start, end in ((-1, 3), (7, 10)):
            with self.assertRaisesRegex(ValueError, "boundary"):
                cover(records, start, end)
        with self.assertRaisesRegex(ValueError, "unordered"):
            cover(records + [records[-1]], 2, 5)


if __name__ == "__main__":
    unittest.main()
