"""CPU-only tests for the paired restore fixture parser."""

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import twin_stats as twins


def log():
    rows = ["test host::twin_cost::device::paired_depth_stencil_matches_native ... adapter=Example"]
    for mode in ("true d24=true", "false d24=true", "false d24=false"):
        prefix = f"steps={mode} width="
        rows.append(prefix + "257 height=257 mip=1 slice=1 phase=preflight block=0 hz=1000000 ticks=[1, 1, 1, 1]")
        large = prefix + "1712 height=960 mip=0 slice=0 phase="
        rows.append(large + "preflight block=0 hz=1000000 ticks=[1, 1, 1, 1]")
        for i in range(4):
            rows.append(large + f"warm block={i} hz=1000000 ticks=[1, 1, 1, 1]")
        for i in range(8):
            rows.append(large + f"aa block={i} hz=1000000 ticks=[20, 20, 20, 20]")
            values = [10, 20, 20, 10] if i % 2 else [20, 10, 10, 20]
            rows.append(large + f"ab block={i} hz=1000000 ticks={values}")
    return rows + ["test result: ok. 1 passed; 0 failed; 0 ignored"]


class TestTwins(unittest.TestCase):
    def test_both_orders_and_all_modes(self):
        report = twins.analyze(log(), 8)
        self.assertEqual(report["verdict"], "inconclusive")
        self.assertEqual(len(report["modes"]), 3)
        for mode in report["modes"].values():
            self.assertEqual(mode["aa"]["median_change_pct"], 0)
            self.assertEqual(mode["ab"]["interval_95_pct"], [-50, -50])
            self.assertEqual(mode["ab"]["restore_us"]["B"]["median"], 10)

    def test_truncated_mixed_and_missing_blocks(self):
        rows = log()
        for case in (rows[:-1], rows + rows, rows[:8] + rows[9:], rows[:45] + rows[-1:]):
            with self.assertRaises(ValueError):
                twins.analyze(case, 8)
        for n in (6, 9, 10):
            with self.assertRaises(ValueError):
                twins.analyze(rows, n)

    def test_bad_sample(self):
        for old, new in (("1000000", "999999"), ("20,", "0,"), ("slice=0", "slice=1"),
                         ("d24=true", "d24=false"), ("aa", "ab")):
            rows = log()
            rows[7] = rows[7].replace(old, new)
            with self.assertRaises(ValueError):
                twins.analyze(rows, 8)
