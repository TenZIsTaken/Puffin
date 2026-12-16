"""Synthetic presentation events only. No desktop access."""
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_focus as f

LIVE = [[24, *f.PRIMARY, True]]
BACKGROUND = [[24, *f.PRIMARY, False]]
OTHER = [[18, *f.PRIMARY, True]]
SMALL = [[24, 0, 0, 1280, 720, True]]


def when(t):
    return datetime(2026, 1, 1, tzinfo=timezone.utc) + timedelta(seconds=t)


class FocusTests(unittest.TestCase):
    def setUp(self):
        self.g = f.Guard()
        self.rows = []
        for t, win in enumerate(([], BACKGROUND, SMALL, LIVE, LIVE, LIVE, LIVE, LIVE, [])):
            self.g.observe(t, win, 0 if t < 5 else 1 if t < 8 else 6)
            self.rows.append([when(t).isoformat(), win])
        self.receipt = self.g.confirmed

    def test_receipt(self):
        self.assertEqual(self.receipt, dict(appeared=1, active=3, confirmed=4, observations=5, hwnd=24))
        f.check(self.receipt, self.rows, when(5), when(7))

    def test_timeout_or_first_marker(self):
        for t, marks in ((f.DEADLINE, 0), (2, 1)):
            with self.assertRaises(ValueError):
                f.Guard().observe(t, BACKGROUND, marks)

    def test_invalid_elapsed(self):
        for t in (7, 8, float("nan"), float("inf")):
            with self.assertRaises(ValueError):
                self.g.observe(t, LIVE, 6)

    def test_changing_or_ambiguous_target(self):
        for changed in (OTHER, LIVE + BACKGROUND):
            g = f.Guard()
            g.observe(1, BACKGROUND, 0)
            with self.assertRaises(ValueError):
                g.observe(2, changed, 0)

    def test_loss_during_hold_or_play(self):
        for win in (BACKGROUND, [], SMALL, OTHER):
            for marks in (None, 0, 1, 5):
                g = f.Guard()
                g.observe(2, LIVE, 0)
                if marks is not None:
                    g.observe(3, LIVE, 0)
                with self.assertRaises(ValueError):
                    g.observe(4, win, marks or 0)

    def test_corrupt_receipt(self):
        for change in (dict(observations=True), dict(observations=4), dict(confirmed=45),
                       dict(active=3.5), dict(hwnd=18), dict(active="3"), dict(extra=1)):
            with self.assertRaises(ValueError):
                f.check({**self.receipt, **change}, self.rows, when(5), when(7))

    def test_monitor_inconsistent(self):
        for i, win in ((1, OTHER), (3, BACKGROUND), (4, SMALL), (6, []), (7, OTHER)):
            copy = list(self.rows)
            copy[i] = [copy[i][0], win]
            with self.assertRaises(ValueError):
                f.check(self.receipt, copy, when(5), when(7))

    def test_missing_or_reordered(self):
        for rows in (self.rows[:7], self.rows[:5] + self.rows[4:]):
            with self.assertRaises(ValueError):
                f.check(self.receipt, rows, when(5), when(7))


if __name__ == "__main__":
    unittest.main()
