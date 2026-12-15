from datetime import datetime, timedelta
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_gpu import parse, summarize


def line(seconds, text):
    date = datetime(2026, 12, 15, 23, 59) + timedelta(seconds=seconds)
    return f"{date.isoformat()}Z INFO larp_gpu::cardzones: {text}\n"


def window(seconds, frames=100, graphics=5, probes=True):
    # A 1 MHz clock. The reported program takes 3 ms per frame, while
    # the sampled stretches here account for only 2 ms in the window.
    if probes:
        yield line(seconds, f"graphics queue pipeline counter coverage frames={frames} hz=1000000 "
                            "lists=100 mesh_lists=2 eligible=260 samples=8 groups=1 sampled_groups=1")
        yield line(seconds, 'graphics queue pipeline counters program="pixel 99" stretches=90 '
                            f'ticks={frames*3000} samples=8 sampled_ticks=2000 vs=120 ps=9600 cs=8 '
                            'mesh_samples=2 amplification=4 mesh=9 primitives=7')
    yield line(seconds, f"graphics queue unsent intervals (LARP_CARD_TIMES) frames={frames} unsent_ms=2.0000 "
                        "before_execute_ms=0.25 thin_ms=0.25 rest_execute_ms=1 other_ms=0.5")
    yield line(seconds, f"the card's time by what ran (LARP_CARD_TIMES), per frame over {frames} frames: "
                        f"graphics queue {graphics} ms in 3 kinds, compute queue 0.80 ms in 1 kinds, "
                        "0.0 marks not taken (list full); the heaviest as ms a frame (stretches a frame, "
                        "the longest stretch in ms): draws: mesh 12 + pixel 99 3.000 (1.0, 6.000); "
                        "between lists 2.111 (5.0, 7.000); the draws of all pipelines by their last stage's "
                        "program (the pixel program where there is one), the heaviest thirty of 1 as ms a frame: "
                        "pixel 99 3.000")


def orbit():
    result = [line(-5, 'puffin: puffin build build="PUFFIN-BUILD-ID:x;"')]
    for seconds, x in zip((0, 30, 40, 70, 80, 110), (0.58, 0, -0.58, 0, 0.68, 0)):
        result.append(line(seconds, f"input script: frame {seconds * 40}, {seconds}.0 s: stick r {x} 0"))
    return result


class TranslationGPUTests(unittest.TestCase):
    def test_last_recording_subsets_and_totals(self):
        detail = line(71, "unsent overlap with last deferred recording (LARP_THIN_GAPS) "
                      "frames=100 gaps=32 thin_ns=25000000 missing_ns=0 no_late_ns=2000000 overflow_ns=0 "
                      "translate_ns=20000000 inline_ns=2000000 closing_ns=3000000 between_ns=2000000 "
                      "after_ns=1000000 sampled_ns=4000000 below_one_ns=100000 cycles=16000000 calls=110 chunks=77")
        def tagged(seconds, row):
            *first, unsent, card = window(seconds)
            return [*first, row, unsent, card]

        prefix = [*orbit(), *tagged(71, detail)]
        report = summarize(*parse([*prefix, *tagged(74, detail), *tagged(78, detail)]), "hold2")
        result = report["last_deferred_recording"]
        self.assertEqual(result["totals"]["gaps"], 64)
        self.assertEqual(result["ms_per_frame"]["translate"], .2)
        self.assertEqual(result["sampled_cycles_per_ns"], 4)
        for bad in (detail.replace("ns=25000000", "ns=27000000"), detail.replace("frames=100", "frames=101"),
                    detail.replace("inline_ns=2000000", "inline_ns=21000000"),
                    detail.replace("sampled_ns=4000000", "sampled_ns=0"), detail.replace("chunks=77", "chunks=0")):
            with self.assertRaises(ValueError):
                parse([*prefix, *tagged(74, bad)])
        with self.assertRaises(ValueError):
            parse([*prefix, *window(74)])

    def test_depth_copy_traffic_excludes_the_subsets_and_skipped_payload(self):
        traffic = line(74, "depth twin recording traffic frames=100 depth_in=2 depth_in_bytes=100 "
                       "depth_out=1 depth_out_bytes=100 stencil_in=2 stencil_in_bytes=128 "
                       "stencil_out=4 stencil_out_bytes=256 compute_bytes=10 covered=8 covered_bytes=128 "
                       "trimmed=7 trimmed_bytes=32 paired_out=2 paired_out_bytes=128 plane_draws=1 "
                       "plane_texels=64 unknown=0")
        lines = [*orbit(), *window(71), *window(74)]
        traffic_data = summarize(*parse([*lines, traffic, *window(79)]), "hold2")["depth_twin_traffic"]
        self.assertEqual(traffic_data["frames"], 100)
        self.assertEqual(traffic_data["copy_bytes_per_frame"], 5.84)
        self.assertEqual(traffic_data["paired_out_bytes"], 128)
        self.assertIsNone(summarize(*parse(lines), "hold2")["depth_twin_traffic"])
        for bad in ([traffic, traffic], [traffic.replace("frames=100", "frames=200")],
                    [traffic.replace("paired_out_bytes=128", "paired_out_bytes=257")]):
            with self.assertRaises(ValueError):
                parse([*lines, *bad])

    def test_keep_only_whole_windows_across_midnight(self):
        play, windows = parse([*orbit(), *window(69, 50, 75), *window(71, 50, 25),
                               *window(74, 100, 5), *window(79, 150, 10), *window(81, 50, 65)])
        result = summarize(play, windows, "hold2")
        self.assertEqual(result["segment_frames"], 400)
        self.assertEqual(result["frames_in_windows"], 250)
        self.assertEqual(result["graphics_ms_per_frame"], 8)
        self.assertEqual(result["compute_ms_per_frame"], 0.8)
        self.assertEqual(result["unsent"]["Unsent total"]["ms_per_observed_frame"], 2)
        self.assertEqual(result["heaviest"]["between lists"]["frames"], 250)
        self.assertEqual(result["draws_by_last_stage"]["pixel 99"]["ms_per_observed_frame"], 3)
        counters = result["pipeline_counters"]
        self.assertEqual(counters["eligible"], 520)
        self.assertEqual(counters["reported_samples"], 16)
        shader = counters["programs"]["pixel 99"]
        self.assertEqual(shader["ps"], 19200)
        self.assertEqual(shader["mesh_samples"], 4)
        self.assertEqual(shader["ms_per_observed_frame"], 3)
        self.assertEqual(shader["us_per_sample"], 250)

    def test_omission_is_not_a_zero_and_no_sample_has_no_cost_estimate(self):
        partial = [row.replace("pixel 99", "pixel 88") for row in window(78, 75, 8, False)]
        play, windows = parse([*orbit(), *window(71, probes=False), *window(73), *partial])
        result = summarize(play, windows, "hold2")
        self.assertEqual(result["frames_in_windows"], 175)
        self.assertEqual(result["pipeline_counters"]["frames"], 100)
        self.assertEqual(result["draws_by_last_stage"]["pixel 88"]["frames"], 75)
        self.assertEqual(result["draws_by_last_stage"]["pixel 99"]["ms_per_observed_frame"], 3)
        self.assertIsNone(summarize(play, [windows[0], windows[2]], "hold2")["pipeline_counters"])
        unsampled = list(window(75))
        unsampled[1] = (unsampled[1].partition(" samples=")[0] + " samples=0 sampled_ticks=0 "
                        "vs=0 ps=0 cs=0 mesh_samples=0 amplification=0 mesh=0 primitives=0")
        unsampled[0] = unsampled[0].replace("samples=8 groups=1 sampled_groups=1", "samples=0 groups=1 sampled_groups=0")
        empty = summarize(*parse([*orbit(), *window(71), *unsampled]), "hold2")
        self.assertIsNone(empty["pipeline_counters"]["programs"]["pixel 99"]["us_per_sample"])

    def test_fail_closed_on_torn_or_incoherent_reports_and_mixed_plays(self):
        first = list(window(71))
        rows = list(window(76))
        for bad in (rows[:-1], rows[1:], rows[:1] + rows[2:], rows[:2] + rows[1:],
                    [rows[0].replace("frames=100", "frames=10"), *rows[1:]],
                    [rows[0], rows[1].replace("mesh_samples=2", "mesh_samples=11"), *rows[2:]],
                    [rows[0], rows[1].replace("sampled_ticks=2000", "sampled_ticks=900000"), *rows[2:]],
                    [*rows[:2], rows[2].replace("thin_ms=0.25", "thin_ms=1"), rows[3]],
                    [*rows[:-1], rows[-1].replace("thirty of 1", "thirty of 2")],
                    orbit(), first):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                parse([*orbit(), *first, *bad])
        with self.assertRaisesRegex(ValueError, "no complete GPU windows"):
            summarize(*parse([*orbit(), *first, *rows]), "hold1")


if __name__ == "__main__":
    unittest.main()
