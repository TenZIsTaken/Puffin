"""Synthetic v1 reports only. No live device, private history or title data."""

import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_prefix_replay as replay


PREFIX = "2026-12-16T02:01:00Z  INFO larp_gpu::host::sendprep::prefix: graphics split "


def record(sequence=69, offset=0):
    # CPU times in us, queue ticks at 2 MHz. The first send's clock
    # lies between 250 and 260. Previous reach is 125 us earlier.
    head = [sequence, 23, 100, 200, 240, 2_000_000]
    groups = [
        [2, 135, 1, 1, 0, 0, 245, 260, 271, 1001, 17, 10000, 0, 0, 9750, 10040, 10110, 250],
        [3, 110, 0, 0, 1, 0, 272, 285, 294, 1005, 20, 10050, 0, 0, 10110, 10150, 10170, 284],
        [5, 198, 2, 0, 0, 0, 295, 315, 320, 1007, 21, 10110, 0, 0, 10170, 10190, 10210, 314],
    ]
    for i in (2, 3, 4):
        head[i] += offset
    for row in groups:
        for i in (1, 6, 7, 8, 9, 10, 17):
            row[i] += offset
        for i in (11, 14, 15, 16):
            row[i] += 2*offset
    return head, groups


def detail(head, groups):
    return f"{PREFIX}readiness v1 head={head} groups={groups}"


def coverage(live=69, sampled=1, matched=1, pending=0, losses=(0,)*6, scans=0):
    totals = [live, sampled, *losses, matched, scans]
    return f"{PREFIX}coverage v1 totals={totals} pending={pending}"


def study(call, guard=16):
    return replay.analyze([detail(*call), coverage()], guard, True)


class PrefixReplay(unittest.TestCase):
    def test_ordered_prefix_intersection_and_full_bracket(self):
        result = study(record())
        first, second = result["prefixes"]
        self.assertEqual(result["total_margin_per_edge_us"], 18)
        self.assertEqual(first["pre_send"], (153, 232))
        self.assertEqual(first["before_drain"], (153, 200))
        self.assertEqual(first["before_proof"], (153, 232))
        self.assertEqual(first["before_drain_no_extra_margin"], (137, 200))
        self.assertEqual(second["prefix_ready_us"], 135)
        self.assertEqual(second["coverage"], "no_uncovered_presend")
        self.assertEqual(result["sensitivity"]["all"]["before_drain"], dict(nonempty=1, union_us=47))
        self.assertEqual(result["sensitivity"]["all"]["before_proof"]["union_us"], 79)
        self.assertEqual(replay.union_us([(1, 6), (4, 9), (12, 17), None]), 13)
        self.assertIn("No earlier release", result["scope"])

    def test_two_groups_entry_clamp_and_tail_flags(self):
        head, groups = record()
        groups[0][1] = 2
        groups[1][13] = 1
        result = study((head, groups[:2]))
        self.assertEqual(result["prefixes"][0]["prefix_ready_us"], head[2])
        self.assertEqual(result["sensitivity"]["no_call_flags"]["prefixes"], 0)
        self.assertEqual(result["sensitivity"]["no_prefix_flags"]["prefixes"], 1)
        self.assertEqual(result["observed_groups"], 2)

    def test_masks_blocks_and_upper_bounds_accumulate(self):
        head, groups = record()
        groups[0][2:6] = [1, 0, 0, 1]
        groups[0][12] = 1
        groups[1][12:14] = [6, 1]
        result = study((head, groups))
        self.assertEqual(result["wait_masks"], {"1": 1, "7": 1})
        self.assertEqual(result["sensitivity"]["no_upper_bounds"]["prefixes"], 0)
        self.assertEqual(result["sensitivity"]["no_queue_waits"]["prefixes"], 0)
        self.assertEqual(result["sensitivity"]["no_blocks"]["prefixes"], 1)
        self.assertTrue(result["prefixes"][1]["upper_bound"])

    def test_unusable_clock_no_prior_mark_and_guard_keep_unknown_distinct(self):
        head, groups = record()
        groups[0][14] = 0
        first = study((head, groups))["prefixes"][0]
        self.assertIsNone(first["before_drain"])
        self.assertEqual(first["coverage"], "no_previous_mark")
        groups[0][14:16] = [9750, 9999]
        self.assertEqual(study((head, groups))["prefixes"][0]["coverage"], "first_before_calibration")
        head, groups = record()
        head[-1] = 500
        result = study((head, groups))
        self.assertEqual(result["sensitivity"]["all"]["coverage"], {"inconsistent_clock_brackets": 2})
        self.assertIsNone(result["sensitivity"]["all"]["before_drain"]["union_us"])
        result = study(record(), 70)
        self.assertEqual(result["prefixes"][0]["coverage"], "consumed_by_clock_margin")
        self.assertEqual(result["sensitivity"]["all"]["before_drain"]["union_us"], 0)
        head, groups = record()
        groups[0][14] = 9751
        self.assertEqual(study((head, groups))["prefixes"][0]["before_drain"], (154, 200))

    def test_out_of_order_delivery_and_intervening_ids(self):
        later = record(143, 65536)
        later[0][1] = 22
        logs = ["unrelated", detail(*later), coverage(143, 2, 1, 1),
                detail(*record()), coverage(143, 2, 2)]
        result = replay.analyze(logs, details=True)
        self.assertEqual([p["sequence"] for p in result["prefixes"]], [69, 69, 143, 143])
        self.assertEqual(result["frame_regressions"], 1)
        self.assertEqual(result["sensitivity"]["all"]["before_drain"]["union_us"], 94)
        self.assertEqual(result["snapshots"][0]["pending"], 1)

    def test_pending_losses_and_racing_counters(self):
        self.assertEqual([i for i in range(1, 506) if replay.sampled(i)],
                         [69, 143, 165, 205, 286, 304, 369, 505])
        lines = [coverage(69, 0, 0), coverage(143, 2, 0, 1),
                 coverage(505, 8, 0, 2, (1, 1, 1, 1, 1, 1), 15)]
        result = replay.analyze(lines)
        self.assertEqual(result["racing_snapshots"], 2)
        self.assertEqual(result["coverage"]["selected_minus_accounted"], 0)
        self.assertEqual(result["coverage"]["totals"]["unavailable_scan"], 15)
        self.assertEqual(result["matched_calls"], 0)
        self.assertIsNone(result["frequency_hz"])
        self.assertIsNone(result["sensitivity"]["all"]["before_drain"]["union_us"])

    def test_reject_mutated_group_fields(self):
        for index, value in ((0, 0), (0, 257), (1, 201), (2, 2), (3, -1), (4, 1), (5, 1), (6, 239),
                             (7, 249), (8, 259), (9, 0), (10, 0), (11, 0), (12, 8), (13, 2),
                             (15, 0), (16, 10039), (17, 244), (17, 261)):
            head, groups = record()
            groups[0][index] = value
            with self.subTest(index=index, value=value), self.assertRaises(ValueError):
                study((head, groups))
        for index, value in ((0, 1), (0, 0), (0, 2**64), (2, 201), (3, 241), (4, 199), (5, 0)):
            head, groups = record()
            head[index] = value
            with self.subTest(index=index, value=value), self.assertRaises(ValueError):
                study((head, groups))
        for index, value in ((0, 2), (1, 99), (6, 270), (9, 1001), (10, 17),
                             (11, 9999), (14, 10010), (15, 10109)):
            head, groups = record()
            groups[1][index] = value
            with self.subTest(index=index, value=value), self.assertRaises(ValueError):
                study((head, groups))

    def test_reject_bad_cross_report_joins_and_coverage(self):
        ready = detail(*record())
        for lines in ([], [ready], [coverage()], [ready, ready, coverage(143, 2, 2)],
                      [ready, coverage(68)], [ready, coverage(69, 0)], [ready, coverage(pending=1)],
                      [coverage(69, 1, 0, 1), coverage(69, 0, 0)], [coverage(165, 0, 0)],
                      [coverage(143, 2, 0, 129)], [coverage(2**64-1, 0, 0)],
                      [coverage(143, 2, 0, 0, (3, 0, 0, 0, 0, 0)),
                       coverage(143, 2, 0, 0, (3, 0, 0, 0, 0, 0))]):
            with self.subTest(rows=len(lines)), self.assertRaises(ValueError):
                replay.analyze(lines)
        for field in ("frequency", "full_id", "fence", "clock", "landed"):
            head, groups = record(143, 1000)
            if field == "frequency":
                head[-1] += 1
            else:
                index, value = {"full_id": (9, 1007), "fence": (10, 21),
                                "clock": (11, 10109), "landed": (15, 10209)}[field]
                groups[0][index] = value
            with self.subTest(field=field), self.assertRaises(ValueError):
                replay.analyze([ready, detail(head, groups), coverage(143, 2, 2)])

    def test_reject_unknown_schema_and_invalid_run(self):
        head, groups = record()
        for line in (detail(head, groups) + " extra", detail(head, groups).replace("v1", "v2"),
                     detail(head[:-1], groups), detail(head, groups[:1]), detail(head, groups*2),
                     detail(head, [g[:-1] for g in groups]), coverage().replace("pending=", "unknown=")):
            with self.assertRaises(ValueError):
                replay.analyze([line, coverage()])
        with TemporaryDirectory() as directory:
            folder = Path(directory)
            (folder/"launcher.log").write_text(detail(head, groups) + "\n" + coverage(), encoding="utf8")
            self.assertEqual(replay.study(folder)["matched_calls"], 1)
            receipt = folder/"run.json"
            receipt.write_text('{"env":{}}', encoding="utf8")
            with self.assertRaises(ValueError):
                replay.study(folder)
            receipt.write_text(json.dumps({"env": {"LARP_PREFIX_TIMES": "1", "LARP_CARD_TIMES": "lists"}}))
            self.assertEqual(replay.study(folder)["matched_calls"], 1)
            (folder/"INVALID.txt").touch()
            with self.assertRaises(ValueError):
                replay.study(folder)


if __name__ == "__main__":
    unittest.main()
