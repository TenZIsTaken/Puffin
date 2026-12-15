"""Synthetic controls for the native binding list experiment."""

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import table_stats


def fixture(scale=1):
    n = 100 * scale * 65536
    b = 120 * scale * 65536
    aa = [n] * 32
    ab = [n, b, b, n, b, n, n, b] * 4
    return {
        "a": "native baked layout", "b": "Puffin decode",
        "workers": 1, "calls_per_batch": 65536, "blocks_per_phase": 8,
        "order": "alternating ABBA BAAB", "exact_preflight_and_postflight": True,
        "scratch_growths_timed": 0, "capture_hash": "b" * 64, "binary_blake3": "c" * 64,
        "aa": {"wall_ns": aa, "thread_cycles": [v * 5 for v in aa]},
        "ab": {"wall_ns": ab, "thread_cycles": [v * 5 for v in ab]},
    }


class TableStatsTests(unittest.TestCase):
    def test_alternation_and_units(self):
        runs = [fixture(1), fixture(2), fixture(3)]
        report = table_stats.analyze(runs)
        self.assertEqual(report["wall_ns"]["ab_median_change_pct"], 20)
        self.assertEqual(report["wall_ns"]["ab_interval_95_pct"], [20, 20])
        self.assertEqual(report["wall_ns"]["median_per_call_puffin"], 240)
        self.assertEqual(report["thread_cycles"]["median_per_call_native"], 1000)
        self.assertEqual(report["thread_cycles"]["aa_max_p95_abs_change_pct"], 0)

    def test_noisy_runs_and_missing_counters(self):
        run = fixture()
        run["aa"]["wall_ns"][0] *= 2
        run["ab"]["thread_cycles"] = None
        run["ab"]["wall_ns"] = [10, 11, 11, 10, 9, 10, 10, 9] * 4
        report = table_stats.analyze([run])
        self.assertIsNone(report["thread_cycles"])
        self.assertGreater(report["wall_ns"]["aa_max_p95_abs_change_pct"], 30)
        self.assertEqual(report["wall_ns"]["ab_order_medians_by_run_pct"],
                         {"ABBA": [10], "BAAB": [-10]})

    def test_repeated_passes_preserve_units_and_decoder_identity(self):
        run = fixture(4)
        run.update(decoder="blocks", passes_per_batch=4, calls_per_batch=4 * 65536)
        report = table_stats.analyze([run])
        self.assertEqual(report["wall_ns"]["median_per_call_puffin"], 120)
        self.assertEqual(report["decoder"], "blocks")
        self.assertEqual(report["passes_per_batch"], 4)
        with self.assertRaises(ValueError):
            table_stats.analyze([fixture(), run])

    def test_mixed_duplicate_unverified_or_truncated_runs(self):
        with self.assertRaises(ValueError):
            table_stats.analyze([fixture(), fixture()])
        for field, value in (
            ("capture_hash", "a" * 64), ("binary_blake3", "e" * 64),
            ("decoder", "blocks"), ("passes_per_batch", 4),
            ("exact_preflight_and_postflight", False), ("workers", True),
            ("blocks_per_phase", 6), ("scratch_growths_timed", 1),
        ):
            with self.subTest(field=field), self.assertRaises(ValueError):
                report = fixture(2)
                report[field] = value
                table_stats.analyze([fixture(), report])
        for field in ("wall_ns", "thread_cycles"):
            with self.subTest(field=field), self.assertRaises(ValueError):
                run = fixture()
                run["ab"][field].pop()
                table_stats.analyze([run])


if __name__ == "__main__":
    unittest.main()
