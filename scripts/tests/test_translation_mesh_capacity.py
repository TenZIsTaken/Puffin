"""Check run selection and tails against explicit packet enumeration."""
import sys
from pathlib import Path
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_mesh_capacity as tool
from test_translation_mesh_runs import A, B, C, fixture, traces


class Capacity(unittest.TestCase):
    def test_thresholds(self):
        lengths = list(range(1, 225))
        for pair, k in ((A, 3), (B, 4), (C, 4)):
            p = fixture(pair, *((n,10) for n in lengths))
            d = tool.report(tool.audit.analyze(traces(p)))
            for n, row in d["totals"].items():
                chosen = [x for x in lengths if x >= n]
                packets = [min(k, x-j) for x in chosen for j in range(0,x,k)]
                self.assertEqual(row["full"], packets.count(k))
                self.assertEqual(row["partial"], sum(1 < x < k for x in packets))
                self.assertEqual(row["dispatch_reduction"], sum(chosen)-len(packets))
                self.assertEqual(row["singles"], packets.count(1))
                self.assertEqual(row["padding"], sum(k-x for x in packets if x>1))

    def test_empty_and_singletons(self):
        report = tool.report(tool.audit.analyze(traces()))
        self.assertIsNone(report["totals"][2]["share_of_direct_calls"])
        report = tool.report(tool.audit.analyze(traces(fixture(B, (1, 99)))))
        self.assertEqual(report["totals"][2]["share_of_direct_calls"], 0)
        self.assertEqual(report["direct_calls"], 1)

    def test_only_whole_reports(self):
        parts = [traces(fixture(C, (n,5)),end=120*n) for n in range(1,5)]
        lines = [line.replace("09:23:29", f"09:23:{30+i}") for i,part in enumerate(parts) for line in part]
        census = tool.audit.analyze(lines)
        bounds = ["2026-12-16T09:23:31Z","2026-12-16T09:23:33+00:00"]
        d = tool.report(census, bounds)
        self.assertEqual((d["windows"], d["last_end"], d["direct_calls"]), (1,360,3))
        with self.assertRaises(ValueError):
            tool.report(census, bounds[::-1])
        with self.assertRaises(ValueError):
            tool.report(census, [bounds[0][:-1],bounds[1]])


if __name__ == "__main__":
    unittest.main()
