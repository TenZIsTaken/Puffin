from datetime import datetime, timedelta
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_supply as supply


def route_data():
    base = datetime(2026, 12, 15, 23, 59, 59)

    def emit(index, body):
        return f"{(base + timedelta(milliseconds=60 * index)).isoformat()}Z INFO {body}"

    def row(label, total, late):
        return (f"{label} {total:.3f} ms in 1.0 stretches, of them {late:.3f} ms in 0.5 before a submission "
                "sent under 1 ms before the list ahead of it ended or after; 0.6 were sent before that, "
                "by 2.00 ms on average and 3.00 at most")

    lines = [emit(-1, 'puffin: puffin build build="PUFFIN-BUILD-ID:synthetic;"')]
    samples = []
    for i, x in enumerate(supply.route.STICK_X):
        end = 2 * i + 10
        lines += [
            emit(i, f"input script: frame {end}, {i}.0 s: stick r {x} 0"),
            emit(i, f"input script: right stick anchor frame={end} present={end}"),
            emit(i, f"{supply.HITCH} dt_ms=40.0 thin_wait_ms=6.0 draws=20"),
            emit(i, f"{supply.PRESENT}{end} dropped=0 indirect=0 us=[20000, 40000]"),
            emit(i, f"{supply.BUDGET}2 dropped=0 draws=30 over_30hz=1 "
                    "thin_wait_us=8000 thin_inline_us=1800 thin_sleep_us=6000"),
            emit(i, f"{supply.gpu.UNSENT} frames=2 gaps=3 other_gaps=1 unsent_ms=2.5000 "
                    "before_execute_ms=0.2500 thin_ms=1.5000 rest_execute_ms=0.5000 other_ms=0.2500 "
                    "longest_before_ms=0.0 longest_thin_ms=1.50 longest_rest_ms=0.50 "
                    "longest_other_ms=0.0 longest_ms=2.0"),
            emit(i, f"{supply.gpu.CARD}2 frames: graphics queue 26.00 ms in 1 kinds, compute queue 0.00 ms "
                    "in 0 kinds, 0.0 marks not taken (list full); heaviest (the longest stretch in ms): "
                    "between lists 4.000 (3.0, 2.0); between lists: lists of one submission 0.500 (1.0, 1.0); "
                    "between lists: a submission not yet sent 2.500 (1.5, 2.0); "
                    f"{supply.SENT} 1.000 (2.0, 1.0); {supply.SENT}, {supply.COPY} 0.750 (1.0, 1.0); "
                    f"{supply.SENT}, {supply.FREE} 0.250 (1.0, 0.5); "
                    "the draws of all pipelines by last stage, the heaviest thirty of 0 as ms a frame: "),
            emit(i, f"{supply.READY}2 frames, by the waits put on their queue ahead of them: "
                    f"{row(supply.FREE, .25, .10)}; {row(supply.COPY, .75, .25)}"),
            emit(i, "send as prepared (LARP_SEND_AS_PREPARED=1) last 5 s: frames=5 calls=15 split_calls=10 "
                    "sent_early_per_frame=1.0 plan_check_ms_per_frame=0.1 order_violations=0 "
                    "sent_with_unsent_dependency=0 unmatched=0"),
        ]
        if i:
            a = base + timedelta(milliseconds=60 * (i - 1))
            # Unequal durations, with a common weighted average of 70.
            for start, stop, level in ((0, 20, 50), (20, 60, 80)):
                samples.append(((a + timedelta(milliseconds=start)), (a + timedelta(milliseconds=stop)),
                                {k: level for k in supply.GPM}))
    return lines, samples


class Supply(unittest.TestCase):
    def test_accounting(self):
        lines, samples = route_data()
        play, rows = supply.join(lines, samples, 33000)
        result = supply.summarize(rows)
        self.assertEqual((result["frames"], result["hit_frames"]), (10, 5))
        self.assertEqual(result["other_cpu_wait_ms"], 2)
        self.assertEqual(result["other_draws"], 10)
        self.assertEqual(result["gpm_percent"]["SM_UTIL"], 70)
        self.assertEqual(result["gpm_coverage"], 1)
        times = result["per_frame_ms_except_draws"]
        self.assertEqual(times["unsent_deferred_less_longest"], .75)
        self.assertEqual(times["model_sleep_min"], .5)
        self.assertEqual(times["model_sleep_max"], 1.5)
        self.assertEqual(times["sent_copy_lead_ge_1"], .5)
        self.assertEqual(times["sent_free_lead_ge_1"], .15)
        self.assertEqual(supply.splits(lines, play)["frames"], 25)

    def test_reject_corrupt_cohorts(self):
        lines, samples = route_data()
        for before, after in (("0.750 ms in", "0.850 ms in"), ("by 2.00", "missing"),
                              ("longest_ms=2.0", "longest_ms=3.0"), ("dt_ms=40.0", "dt_ms=39.9"),
                              (supply.gpu.UNSENT, "missing"),
                              ("dropped=0", "dropped=1"), ("thin_sleep_us=6000", "thin_sleep_us=6500")):
            with self.subTest(field=before), self.assertRaises(ValueError):
                supply.join([l.replace(before, after) for l in lines], samples, 33000)
        with self.assertRaises(ValueError):
            supply.join(lines, samples[1:], 33000)
        with self.assertRaises(ValueError):
            supply.join(lines, samples, 40001)

    def test_counter_times_and_integrity(self):
        row = dict(begin="2026-01-01T04:00:00+04:00", end="2026-01-01T04:00:01+04:00",
                   **{key: "10" for key in supply.GPM})
        self.assertEqual(supply.counters([row])[0][0], datetime(2026, 1, 1))
        for bad in ([row, row], [dict(row, SM_UTIL="nan")], [dict(row, begin="2026-01-01")]):
            with self.assertRaises(ValueError):
                supply.counters(bad)


class OrderedGroups(unittest.TestCase):
    def test_indistinguishable_baselines(self):
        early, late = (2, 1, 4, 0), (10, 1, 4, 0)
        a = [early, late]
        b = [late, early]
        baseline = supply.ordered_groups(a, 6)
        self.assertEqual(baseline, supply.ordered_groups(b, 6))
        self.assertEqual(baseline[-1]["end"], 19)
        self.assertEqual(supply.ordered_groups(a, 6, proof_at=0)[-1]["end"], 15)
        self.assertEqual(supply.ordered_groups(b, 6, proof_at=0), baseline)
        self.assertEqual(supply.ordered_groups(a, 6, proof_at=10), baseline)
        self.assertGreater(supply.ordered_groups(b, 6, proof_at=0, guard_cost=1)[-1]["end"], 19)

    def test_earlier_send_can_just_move_the_gap(self):
        groups = [(2, 1, 4, 12), (10, 1, 4, 0)]
        before = supply.ordered_groups(groups, 6)
        after = supply.ordered_groups(groups, 6, proof_at=0)
        self.assertEqual(before[-1]["end"], after[-1]["end"])
        self.assertEqual(before[0]["unsent"], 5)
        self.assertEqual(after[0]["unsent"], 0)
        self.assertEqual(after[0]["sent"], 6)

    def test_invalid_times(self):
        for bad in ([], [(1, 2)], [(1, 2, -1, 0)], [(1, float("inf"), 3, 0)]):
            with self.assertRaises(ValueError):
                supply.ordered_groups(bad, 0)


if __name__ == "__main__":
    unittest.main()
