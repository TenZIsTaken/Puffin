from contextlib import redirect_stderr, redirect_stdout
from datetime import datetime, timedelta
from io import StringIO
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_route import main, measure, plays


def log(seconds, text):
    at = datetime(2026, 12, 15, 23, 59, 45, 210339) + timedelta(seconds=seconds)
    return f"[stderr] {at.isoformat(timespec='microseconds')}Z  INFO puffin: {text}\n"


def orbit():
    return [
        log(elapsed, f"input script: frame {frame}, {elapsed:.1f} s: stick r {x} 0")
        for elapsed, frame, x in [
            (0, 100, 0.58), (29.983, 1000, 0), (40, 1300, -0.58),
            (70, 2200, 0), (80, 2400, 0.68), (109.975321, 3400, 0),
        ]
    ]


def hitch(seconds, ms):
    return log(seconds, f"hitch: frame interval exceeded threshold dt_ms={ms} draws=1")


class TranslationRouteTests(unittest.TestCase):
    def sequence(self):
        marks = orbit()
        anchored = []
        for line, end in zip(marks, (3, 33, 43, 73, 83, 113)):
            frame = line.split("frame ")[1].split(",")[0]
            anchored.extend([log(0, f"input script: right stick anchor frame={frame} present={end}"), line])
        values = [1, 1] + list(range(1_000, 1_110)) + [5_000_000] * 2
        windows = [
            log(5, f"present interval sequence end=43 dropped=2 indirect=0 us={values[:42]}"),
            log(110, f"present interval sequence end=115 dropped=0 indirect=1 us={values[42:]}"),
        ]
        return anchored + windows

    def test_complete_present_intervals_preserve_order_and_boundaries(self):
        stats = measure(next(plays(self.sequence())))
        self.assertEqual(stats["Present intervals"], 110)
        self.assertEqual(stats["Present p50 (ms)"], 1.054)
        self.assertEqual(stats["Present p95 (ms)"], 1.104)
        self.assertEqual(stats["Present p99 (ms)"], 1.108)
        self.assertEqual(stats["Hold 2 present FPS"], round(10e6 / sum(range(1070, 1080)), 3))
        self.assertEqual(stats["Covered drops"], 2)
        self.assertEqual(stats["Covered indirect skips"], 1)

    def test_present_intervals_fail_closed(self):
        lines = self.sequence()
        for broken in (lines[1:], lines[:-1], lines[:-2], lines + lines[-1:],
                       lines[:-1] + [lines[-1].replace("end=115", "end=116")],
                       lines[:-1] + [lines[-1].replace("1042", "0")],
                       lines[:-1] + [lines[-1].replace("]", "")]):
            with self.assertRaises(ValueError):
                measure(next(plays(broken)))

    def test_drop_reports_separate_preload_and_boundary_windows(self):
        def budget(seconds, drops):
            return log(seconds, f"frame budget frames=100 draws=4000 dropped={drops}")

        lines = [budget(-3, 999), *orbit(), budget(2, 3), budget(40, 5), budget(100, 7), budget(111, 11)]
        start = ["[launcher] Play game\n"]
        stats = measure(next(plays(start + lines)))
        self.assertEqual(stats["Drops in full windows"], 12)
        self.assertEqual(stats["Drops at boundaries"], 14)
        for incomplete in (lines[1:], lines[:-1], lines[:8] + [budget(4, "bad")] + lines[8:]):
            self.assertNotIn("Drops in full windows", measure(next(plays(start + incomplete))))

    def test_exact_timestamps_and_frame_ids_across_midnight_ignore_menu_press(self):
        lines = [log(-3, "input script: frame 4, 1.0 s: press A 200 ms"), *orbit()]
        stats = measure(next(plays(lines)))
        self.assertEqual(stats["Frames begun"], 3300)
        self.assertAlmostEqual(stats["Seconds"], 109.975321)
        self.assertEqual(stats["Route FPS"], 30.01)
        self.assertEqual(stats["Pan 1 FPS"], 30.02)
        self.assertEqual(stats["Hold 2 FPS"], 20)
        self.assertNotIn("Logged > 50 ms", stats)

    def test_hitch_time_boundaries_strict_thresholds_and_no_draw_filter(self):
        marks = orbit()
        lines = [marks[0], hitch(0, 199), hitch(2, 33.3), hitch(4, 33.4), hitch(6, 50),
                 hitch(7, 65), hitch(8, 100), *marks[1:], hitch(109.975321, 101), hitch(109.975322, 299)]
        stats = measure(next(plays(lines)))
        self.assertEqual(stats["Logged hitches"], 6)
        self.assertEqual(stats["Logged > 33.33 ms"], 5)
        self.assertEqual(stats["Logged > 50 ms"], 3)
        self.assertEqual(stats["Logged > 65 ms"], 2)
        self.assertEqual(stats["Logged > 100 ms"], 1)
        self.assertEqual(stats["Longest logged (ms)"], 101)

    def test_percentile_ranks_use_all_frames_but_never_guess_an_unlogged_value(self):
        marks = orbit()
        # 3300 frames, so the 34th and 166th slowest intervals set p99 and p95.
        for count in (33, 34, 165, 166):
            lines = [marks[0], *(hitch(1 + i / 10, 200 - i) for i in range(count)), *marks[1:]]
            stats = measure(next(plays(lines)))
            self.assertEqual(stats.get("Est. p99 interval (ms)"), 167 if count >= 34 else None)
            self.assertEqual(stats.get("Est. p95 interval (ms)"), 35 if count >= 166 else None)
        excess = measure(next(plays([marks[0], hitch(1, 33.3), hitch(2, 133.3), *marks[1:]])))
        self.assertEqual(excess["Logged excess (s)"], 0.1)

    def test_separate_plays_never_form_a_route(self):
        build = log(-5, 'puffin build build="PUFFIN-BUILD-ID:rev1;"')
        a, b = orbit()[:3], orbit()[3:]
        for lines in ([build, *a, build, *b], ["[launcher] Play game", *a, "[launcher] Play finished",
                                              "[launcher] Play game", *b, "[launcher] Game stopped"]):
            sessions = list(plays(lines))
            self.assertEqual(len(sessions), 2)
            for play in sessions:
                with self.assertRaisesRegex(ValueError, "incomplete"):
                    measure(play)

    def test_ambiguous_bad_or_non_monotonic_markers_are_rejected(self):
        original = orbit()
        for bad in (original + original, original[::-1],
                    [original[0].replace("0.58", "-0.58"), *original[1:]],
                    [original[0].replace("0.58 0", "0.58 1"), *original[1:]],
                    [original[0].replace("frame 100,", "frame 1000,"), *original[1:]],
                    [original[0].replace("2026-", "broken-"), *original[1:]]):
            with self.assertRaises(ValueError):
                measure(next(plays(bad)))

    def test_cli_reports_missing_and_incomplete_logs_and_keeps_valid_plays(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "launcher.log"
            start = "[launcher] Play game\n"
            path.write_text(start + "".join(orbit()) + start + orbit()[0], encoding="utf-8")
            stdout, stderr = StringIO(), StringIO()
            with redirect_stdout(stdout), redirect_stderr(stderr):
                self.assertNotEqual(main([directory, str(path.with_name("missing.log"))]), 0)
            self.assertIn("30.01", stdout.getvalue())
            self.assertIn("incomplete", stderr.getvalue())
            self.assertIn("missing.log", stderr.getvalue())
            stdout = StringIO()
            with redirect_stdout(stdout), redirect_stderr(StringIO()):
                self.assertNotEqual(main(["--last", "1", str(path)]), 0)
            self.assertNotIn("Route FPS", stdout.getvalue())


if __name__ == "__main__":
    unittest.main()
