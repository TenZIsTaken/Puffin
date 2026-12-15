import io
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_anticipation as a


def key(i):
    return f"{i:032x}"


def row(i, known=False, depth=1, state=1, pixel=2, family=None):
    return a.Row(i, key(i), int(known), depth, state, family or i, i, pixel, 0, 0, 0)


def wait(i, start_ms, end_ms):
    return a.Wait(key(i), start_ms * 1000, end_ms * 1000, True, False)


class AnticipationTests(unittest.TestCase):
    def test_catalog_footer_and_duplicates(self):
        header = "\t".join(a.Row.__annotations__) + "\n"
        sample = f"1\t{key(1)}\t0\t1\t1\t1\t1\t2\t0\t0\t0\n"
        footer = "#end\t3\t1\t1\t0\n"
        rows, totals = a.catalog(io.StringIO(header + sample + footer))
        self.assertEqual(rows, [row(1)])
        self.assertEqual(totals["records"], 3)
        for data in (header + sample, header + sample * 2 + footer, header + sample + footer * 2):
            with self.assertRaises(ValueError):
                a.catalog(io.StringIO(data))

    def test_log_parser_and_multithread_union(self):
        log = io.StringIO("".join(
            f"2026-12-15T22:01:01.000000Z INFO pipeline: stall on draw/dispatch ms={ms} "
            f"key={key(i)} prior_draw=false tier=0 warmed=true\n"
            for i, ms in [(4, 100), (4, 76), (8, 50)]
        ))
        waits = a.read_waits(log)
        report = a.analyze([row(4), row(8)], waits, 1024)
        self.assertEqual(report["waits"], 3)
        self.assertEqual(report["keys"], 2)
        self.assertEqual(report["wait_union_ms"], 100)
        self.assertEqual(report["wait_sum_ms"], 226)
        # Removing one overlapping key leaves 50 ms of simultaneous wait.
        hits = a.coverage([(key(4), None)], waits, 1, 1024)
        self.assertEqual(hits["lead_0ms"], dict(keys=1, exclusive_union_ms=50))

    def test_follow_has_no_lookahead_or_repeated_credit(self):
        records = [row(1, True), row(2), row(3), row(4), row(5, depth=0), row(6, state=2)]
        prefix = [wait(2, 100, 500), wait(2, 400, 502)]
        later = [wait(3, 250, 700), wait(4, 1200, 1300)]
        plan = a.follow(records, prefix, False)
        self.assertEqual(plan, [(key(3), 500000), (key(4), 500000)])
        full = a.follow(records, prefix + later, False)
        self.assertEqual(plan, full)
        estimate = a.coverage(full, prefix + later, 2, 1000)
        self.assertEqual(estimate["max_mean_bytes_per_proposal"], 500)
        self.assertEqual(estimate["lead_500ms"], dict(keys=1, exclusive_union_ms=100))
        self.assertEqual(estimate["lead_0ms"]["keys"], 1)

    def test_reactive_budget_includes_false_positives(self):
        rows = [row(i) for i in range(1, 60)]
        waits = [wait(1, 0, 100), wait(40, 900, 1100)]
        proposals = a.follow(rows, waits, True)
        self.assertEqual(len(proposals), 16)
        self.assertEqual(proposals[:8], a.follow(rows, waits[:1], True))
        self.assertEqual(a.coverage(proposals, waits, 8, 512)["lead_0ms"]["keys"], 0)

    def test_strict_lead_boundary_and_budget(self):
        waits = [wait(1, 1, 100), wait(2, 100, 200), wait(3, 101, 201)]
        plan = [(key(2), 0), (key(3), 0)]
        result = a.coverage(plan, waits, 2, 400)
        self.assertEqual(result["lead_100ms"]["keys"], 1)
        self.assertEqual(result["lead_500ms"]["keys"], 0)
        self.assertEqual(a.coverage(plan, waits, 1, 400)["lead_100ms"]["keys"], 0)

    def test_missing_keys_and_known_history_remain_in_denominator(self):
        rows = [row(1, True), row(2)]
        target = [wait(1, 1, 100), wait(99, 200, 300)]
        report = a.analyze(rows, target, 128)
        self.assertEqual(report["missing_from_base_catalog"], 1)
        self.assertEqual(report["already_in_seed_history"], 1)
        self.assertEqual(report["keys"], 2)
        self.assertTrue(all(r["lead_0ms"]["keys"] == 0 for p in report["policies"].values() for r in p))


if __name__ == "__main__":
    unittest.main()
