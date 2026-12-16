"""Synthetic proof snapshots, with intentionally delayed GPU observations."""
from pathlib import Path
import sys
import unittest

sys.path[:0] = [str(Path(__file__).resolve().parent), str(Path(__file__).resolve().parents[1])]
import test_translation_prefix_replay as fixture
import translation_split_head as split


def timed(t, text):
    return f"2026-12-16T02:01:{t:02}Z " + text.split(" ", 1)[1]


def study(lines):
    return split.report(lines, split.stamp("2026-12-16T02:01:01Z"), split.stamp("2026-12-16T02:01:11Z"))


def after_route():
    return [timed(2, fixture.coverage(0, 0, 0)), timed(7, fixture.coverage(matched=0, pending=1)),
            timed(15, fixture.detail(*fixture.record())), timed(15, fixture.coverage())]


class Head(unittest.TestCase):
    def test_delayed_delivery_follows_proof(self):
        result = study(after_route())
        self.assertEqual(result["scope"]["matched"], 1)
        actual = result["samples"]["16"]["unflagged"]
        self.assertEqual(actual["observed_union_us"], 79)
        self.assertEqual(actual["segments"]["ready_before_suffix"]["union_us"], 45)
        self.assertEqual(actual["segments"]["both_ready_before_drain"]["union_us"], 2)
        self.assertEqual(actual["segments"]["drain_to_proof"]["union_us"], 32)
        self.assertEqual(actual["latest_ready"], dict(suffix=1))

    def test_previous_call_reporting_late_is_excluded(self):
        lines = after_route()
        lines[0] = timed(2, fixture.coverage(matched=0, pending=1))
        result = study(lines)
        self.assertEqual(result["scope"]["matched"], 0)
        self.assertIsNone(result["samples"]["0"]["all"]["observed_union_us"])

    def test_pending_work_is_not_invented(self):
        result = study(after_route()[:2])
        self.assertEqual(result["scope"]["unmatched"], 1)
        self.assertEqual(result["samples"]["16"]["all"]["calls"], 0)

    def test_head_can_be_the_last_ready(self):
        head, rows = fixture.record()
        rows[0][1] = 200
        rows[-1][12] = 1
        lines = after_route()
        lines[2] = timed(15, fixture.detail(head, rows))
        actual = study(lines)["samples"]["16"]
        self.assertEqual(actual["unflagged"]["calls"], 0)
        self.assertEqual(actual["all"]["segments"]["ready_before_suffix"]["union_us"], 0)
        self.assertEqual(actual["all"]["segments"]["waiting_for_head"]["union_us"], 47)
        self.assertEqual(actual["all"]["latest_ready"], dict(head=1))

    def test_invalid_clocks_and_missing_windows(self):
        lines = after_route()
        for t in (2, 1, 11):
            lines[1] = timed(t, lines[1])
            with self.assertRaises(ValueError):
                study(lines)


if __name__ == "__main__":
    unittest.main()
