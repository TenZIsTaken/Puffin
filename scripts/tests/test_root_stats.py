from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import root_stats


def fixture():
    rows = [root_stats.HEADER]
    base = ["f" * 64, "a" * 64, "10", "13", "32", "5", "10", "120", "48"]
    for block in range(12):
        for phase in ("AA", "AB"):
            for pos, arm in enumerate(("ABBA", "BAAB")[block % 2]):
                native = phase == "AA" or arm == "A"
                rows.append(base + [phase, str(block), str(pos), arm, "native" if native else "puffin",
                                    "1536" if native else "2304", "2000" if native else "2500"])
    return rows


class RootStats(unittest.TestCase):
    def test_paired_order_and_bind_units(self):
        data = root_stats.analyze([root_stats.parse(fixture())])
        self.assertEqual(data["wall_ns"]["median_per_call_native"], 1.0)
        self.assertEqual(data["wall_ns"]["median_per_call_puffin"], 1.5)
        self.assertEqual(data["wall_ns"]["aa_max_p95_abs_change_pct"], 0.0)
        self.assertEqual(data["thread_cycles"]["ab_median_change_pct"], 25.0)

    def test_reject_incomplete_mixed_or_duplicate_inputs(self):
        for index, value in [(0, "b" * 64), (10, "7"), (12, "X"), (13, "other"), (15, "0")]:
            rows = fixture()
            rows[-1][index] = value
            with self.assertRaises(ValueError):
                root_stats.parse(rows)
        with self.assertRaises(ValueError):
            root_stats.parse(fixture()[:-1])
        run = root_stats.parse(fixture())
        with self.assertRaises(ValueError):
            root_stats.analyze([run, run])


if __name__ == "__main__":
    unittest.main()
