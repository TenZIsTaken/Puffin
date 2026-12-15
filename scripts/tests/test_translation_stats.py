from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_stats import memory_samples, sessions, summarize


def window(frames, us, draws, prep):
    return [
        f"times between presents over {frames} frames: 99th 55.0, total interval {us} us",
        f"({prep} ms preparing: ...), {draws} draws/frame; dropped per frame: 0 without a host pipeline",
    ]


def budget_window(frames, us, draws, prep, counters):
    intervals, fps = window(frames, us, draws, prep)
    return [intervals, f"INFO larp_gpu::host: frame budget frames={frames} {counters}", fps]


def close_report(frames, titles, appended, pooled, batches, inline_us, pool_us, requested="true"):
    return (f"INFO larp_gpu::host: submission title close totals frames={frames} requested={requested} "
            f"titles={titles} appended={appended} pooled={pooled} batches={batches} "
            f"inline_us={inline_us} pool_us={pool_us}")


def pressure_report(phase, two_ms, one_ms, two_entries, one_entries, recoveries):
    return (f"INFO larp_gpu::pipeline::make: host pipeline workers: Windows bulk memory pressure phase={phase} "
            f"two_worker_limit_ms={two_ms} one_worker_limit_ms={one_ms} two_worker_entries={two_entries} "
            f"one_worker_entries={one_entries} full_recoveries={recoveries}")


def card_line(frames, graphics, compute, stretches):
    return (f"INFO larp_gpu::cardzones: the card's time by what ran (LARP_CARD_TIMES), per frame over "
            f"{frames} frames: graphics queue {graphics} ms in 3 kinds, compute queue {compute} ms in 0 kinds, "
            f"0.0 marks not taken (list full); the heaviest as ms a frame (stretches a frame, "
            f"the longest stretch in ms): {stretches}")


class TranslationStats(unittest.TestCase):
    def test_pipeline_counter_records_preserve_card_report_pairing(self):
        lines = [
            *window(100, 5000000, 2000, 8),
            "graphics queue pipeline counter coverage frames=100 hz=1000",
            'graphics queue pipeline counters program="compute 1" stretches=10',
            card_line(100, 17, 0, "compute 1 17.000 (1.0, 17.000)"),
        ]
        self.assertEqual(summarize(lines)["Graphics queue (ms/frame)"], 17)
        lines.insert(-1, "unrelated")
        self.assertNotIn("Graphics queue (ms/frame)", summarize(lines))

    def test_weighted_windows_exclude_menu_and_incomplete_samples(self):
        lines = (window(300, 5000000, 11, 1) + window(50, 3000000, 2000, 20)
                 + window(150, 5000000, 4000, 12) + window(80, 1000000, 5000, 2)[:1])
        stats = summarize(lines)
        self.assertEqual(stats["Frames"], 200)
        self.assertEqual(stats["FPS"], 25)
        self.assertEqual(stats["Preparation (ms/frame)"], 14)
        self.assertEqual(stats["Draws/frame"], 3500)
        self.assertNotIn("Startup queue (s)", stats)
        self.assertNotIn("Order or dependency violations", stats)
        self.assertNotIn("Frames with budget reports", stats)

    def test_budget_totals_override_tail_averages_and_filter_menus(self):
        stats = summarize([
            *budget_window(150, 5000000, 30, 4,
                           "draws=900000 dropped=1 over_30hz=20 over_40ms=9 over_50ms=4 over_2ticks=2 "
                           "prep_us=1200000 present_us=200000 thin_wait_us=400000 thin_inline_us=100000 "
                           "thin_sleep_us=300000 pso_wait_us=10 gpu_wait_us=100"),
            *budget_window(50, 2500000, 5000, 20,
                           "draws=50000 dropped=0 over_30hz=40 over_40ms=31 over_50ms=10 over_2ticks=5 "
                           "prep_us=800000 present_us=400000 thin_wait_us=100000 thin_inline_us=0 "
                           "thin_sleep_us=100000 pso_wait_us=10 gpu_wait_us=100"),
            *budget_window(20, 1000000, 6000, 99, "draws=19999 over_30hz=20 dropped=500"),
        ])
        self.assertEqual(stats["Frames"], 200)
        self.assertEqual(stats["Frames with budget reports"], 200)
        self.assertEqual(stats["FPS"], 26.67)
        self.assertEqual(stats["Draws/frame"], 4750)
        self.assertEqual(stats["Preparation (ms/frame)"], 10)
        self.assertEqual(stats["Missing pipeline draws (measured)"], 1)
        self.assertEqual(stats["Max missing pipelines/frame (window avg)"], 0.0067)
        self.assertEqual(stats["Frames over 30 FPS budget (%)"], 30)
        self.assertEqual(stats["Frames over 40 ms (%)"], 20)
        self.assertEqual(stats["Frames over 50 ms (%)"], 7)
        self.assertEqual(stats["Frames over 2 ticks at 30 Hz (%)"], 3.5)
        self.assertEqual(stats["Present (ms/frame)"], 3)
        self.assertEqual(stats["Thin wait (ms/frame)"], 2.5)
        self.assertEqual(stats["Thin inline (ms/frame)"], 0.5)
        self.assertEqual(stats["Thin sleep (ms/frame)"], 2)
        self.assertEqual(stats["Pipeline wait (ms/frame)"], 0.0001)
        self.assertEqual(stats["GPU wait (ms/frame)"], 0.001)

    def test_partial_budget_counters_use_only_their_reported_frames(self):
        stats = summarize([
            *budget_window(50, 2000000, 2000, 20, "draws=150000 prep_us=500000 over_30hz=20 present_us=50000"),
            *budget_window(100, 2000000, 2000, 10, "over_40ms=8 gpu_wait_us=0 over_50ms=101"),
            *window(50, 2000000, 2000, 30),
        ])
        self.assertEqual(stats["Frames"], 200)
        self.assertEqual(stats["Frames with budget reports"], 150)
        self.assertEqual(stats["Preparation (ms/frame)"], 15)
        self.assertEqual(stats["Frames over 30 FPS budget (%)"], 40)
        self.assertEqual(stats["Frames over 40 ms (%)"], 8)
        self.assertEqual(stats["Present (ms/frame)"], 1)
        self.assertEqual(stats["GPU wait (ms/frame)"], 0)
        self.assertNotIn("Frames over 50 ms (%)", stats)
        self.assertNotIn("Pipeline wait (ms/frame)", stats)
        self.assertNotIn("Missing pipeline draws (measured)", stats)

    def test_unpaired_or_ambiguous_budget_reports_do_not_cross_windows(self):
        intervals, fps = window(100, 5000000, 2500, 8)
        budget = "frame budget frames=100 draws=130000 dropped=2 over_30hz=50"
        stats = summarize([
            budget, intervals, fps,
            intervals, "frame budget frames=99 draws=198000 dropped=8", fps,
            intervals, budget, intervals, fps,
            intervals, budget, budget, fps,
            intervals, budget,
        ])
        self.assertEqual(stats["Frames"], 400)
        self.assertEqual(stats["Draws/frame"], 2500)
        self.assertNotIn("Frames with budget reports", stats)
        self.assertNotIn("Missing pipeline draws (measured)", stats)

    def test_sparse_submit_and_card_timings_are_weighted_per_reported_counter(self):
        first, budget, fps = budget_window(100, 4000000, 12, 8, "draws=150000")
        second, later = window(50, 2000000, 2000, 10)
        stats = summarize([
            first, budget,
            "submission stage totals frames=100 small_send_us=620000 steps_us=100000 sync_us=0",
            fps,
            card_line(100, 36, 0, "between lists: a submission not yet sent 4.922 (1.0, 30.426); "
                      "layer: DLSS Ray Reconstruction 4.728 (1.0, 5.667); "
                      "between lists: a submission sent and not begun 1.451 (12.9, 2.836)"),
            second,
            "submission stage totals frames=50 steps_us=200000 heap_send_us=250000 "
            "heap_gather_us=1000 heap_partition_us=9000 heap_stage_us=100000 heap_writers_us=2000 heap_dispatch_us=120000 "
            "heap_cut_us=500 copy_signal_us=12500 tile_mappings_us=0",
            later,
            card_line(50, 30, 3, "between lists: a submission not yet sent (compute queue) 8.699 (1.0, 10.0); "
                      "between lists: a submission sent and not begun, behind a wait for the copy queue "
                      "1.069 (8.2, 2.836); between lists: a list the queue had and not begun, "
                      "after layer: DLSS Ray Reconstruction 0.444 (1.2, 3.333)"),
            *window(100, 4000000, 5000, 12),
        ])
        self.assertEqual(stats["Frames"], 250)
        self.assertEqual(stats["Frames with submit timings"], 150)
        self.assertEqual(stats["Submit steps (ms/frame)"], 2)
        self.assertEqual(stats["Submit small_send (ms/frame)"], 6.2)
        self.assertEqual(stats["Submit heap_send (ms/frame)"], 5)
        self.assertEqual(stats["Submit heap_gather (ms/frame)"], 0.02)
        self.assertEqual(stats["Submit heap_partition (ms/frame)"], 0.18)
        self.assertEqual(stats["Submit heap_stage (ms/frame)"], 2)
        self.assertEqual(stats["Submit heap_writers (ms/frame)"], 0.04)
        self.assertEqual(stats["Submit heap_dispatch (ms/frame)"], 2.4)
        self.assertEqual(stats["Submit heap_cut (ms/frame)"], 0.01)
        self.assertEqual(stats["Submit copy_signal (ms/frame)"], 0.25)
        self.assertEqual(stats["Submit tile_mappings (ms/frame)"], 0)
        self.assertNotIn("Submit execute (ms/frame)", stats)
        self.assertEqual(stats["Frames with GPU timings"], 150)
        self.assertEqual(stats["Graphics queue (ms/frame)"], 34)
        self.assertEqual(stats["Compute queue (ms/frame)"], 1)
        self.assertEqual(stats["Graphics gap before send (ms/frame)"], 4.922)
        self.assertEqual(stats["Graphics gap after send (ms/frame)"], 1.451)
        self.assertEqual(stats["DLSS Ray Reconstruction (ms/frame)"], 4.728)

    def test_truncated_stage_line_does_not_count_as_coverage(self):
        interval, fps = window(100, 5000000, 2000, 8)
        stats = summarize([interval, "submission stage totals frames=100 lock_us=", fps], 1000)
        self.assertNotIn("Frames with submit timings", stats)
        self.assertNotIn("Submit lock (ms/frame)", stats)

    def test_title_close_times_and_coverage_use_only_matched_busy_frames(self):
        first, budget, fps = budget_window(100, 4000000, 10, 8, "draws=150000")
        second, later = window(50, 2000000, 2000, 10)
        stats = summarize([
            first, budget, "submission stage totals frames=100 preludes_us=250000",
            close_report(100, 2000, 500, 1200, 150, 50000, 120000), fps,
            second, close_report(50, 400, 100, 0, 0, 40000, 0), later,
            first, "submission stage totals frames=100 preludes_us=350000", later,
            first, close_report(100, 99999, 0, 0, 0, 999999, 0), fps,  # Menu
        ])
        self.assertEqual(stats["Frames"], 250)
        self.assertEqual(stats["Frames with submit timings"], 200)
        self.assertEqual(stats["Submit preludes (ms/frame)"], 3)
        self.assertEqual(stats["Title close samples"], 2)
        self.assertEqual(stats["Frames with title close timings"], 150)
        self.assertEqual(stats["Title close coverage (%)"], 60)
        self.assertEqual(stats["Parallel close requested"], "true")
        self.assertEqual(stats["Title closes/frame"], 16)
        self.assertEqual(stats["Title closes appended/frame"], 4)
        self.assertEqual(stats["Title closes pooled/frame"], 8)
        self.assertEqual(stats["Title close batches/frame"], 1)
        self.assertEqual(stats["Title close inline (ms/frame)"], 0.6)
        self.assertEqual(stats["Title close pool (ms/frame)"], 0.8)
        self.assertEqual(stats["Title close total (ms/frame)"], 1.4)
        self.assertFalse(any("heap pair" in label for label in stats))

    def test_late_heap_pairs_use_only_busy_frames_with_explicit_counts(self):
        first, fps = window(100, 4000000, 2000, 8)
        second, later = window(50, 2000000, 2000, 8)
        _, menu = window(100, 4000000, 10, 8)
        close = close_report(100, 100, 0, 0, 0, 50000, 0)
        stats = summarize([
            first, close, fps,  # Earlier build
            first, close + " late_heap_pairs=225", fps,
            second, close_report(50, 50, 0, 0, 0, 25000, 0) + " late_heap_pairs=0", later,
            first, close + " late_heap_pairs=999", menu,
            second, close + " late_heap_pairs=999", later,  # Frame count mismatch
        ])
        self.assertEqual(stats["Frames"], 300)
        self.assertEqual(stats["Frames with title close timings"], 250)
        self.assertEqual(stats["Late heap pair samples"], 2)
        self.assertEqual(stats["Frames with late heap pair counts"], 150)
        self.assertEqual(stats["Late heap pair coverage (%)"], 50)
        self.assertEqual(stats["Late heap pairs/frame"], 1.5)

    def test_heap_packet_counts_require_both_fields_and_matching_busy_windows(self):
        first, fps = window(100, 4000000, 2000, 8)
        close = close_report(100, 100, 0, 0, 0, 50000, 0)
        stats = summarize([
            first, close, fps,
            first, close + " heap_packets=12", fps,
            first, close + " heap_packets=12 heap_packet_pairs=bad", fps,
            first, close + " heap_packets=250 heap_packet_pairs=50", fps,
            first, close + " heap_packets=0 heap_packet_pairs=0", fps,
        ])
        self.assertEqual(stats["Frames with heap packet counts"], 200)
        self.assertEqual(stats["Early heap packets/frame"], 1.25)
        self.assertEqual(stats["Paired heap packets/frame"], 0.25)

    def test_late_heap_pairs_distinguish_zero_from_unusable_counts(self):
        interval, fps = window(100, 4000000, 2000, 8)
        close = close_report(100, 0, 0, 0, 0, 0, 0) + " late_heap_pairs="
        zero = summarize([interval, close + "0", fps])
        self.assertEqual(zero["Late heap pairs/frame"], 0)
        self.assertEqual(zero["Late heap pair coverage (%)"], 100)
        for value in ("", "-1", "0.5", "2 late_heap_pairs=4"):
            with self.subTest(value=value):
                stats = summarize([interval, close + value, fps])
                self.assertFalse(any("heap pair" in label for label in stats))

    def test_missing_torn_or_duplicate_close_reports_cannot_cross_windows(self):
        interval, fps = window(100, 5000000, 2000, 8)
        close = close_report(100, 500, 100, 0, 0, 40000, 0)
        stats = summarize([
            close, interval, fps,
            interval, close.replace("frames=100", "frames=99"), fps,
            interval, close, interval, fps,
            interval, close, close, fps,
            interval, close[:-1], fps,
            interval, close.replace("titles=500", "titles=-2"), fps,
            interval, close + " inline_us=12000", fps,
            interval, "submission stage totals frames=100 preludes_us=400000", fps,
            interval, close,
        ])
        self.assertEqual(stats["Frames with submit timings"], 100)
        self.assertFalse(any("close" in label for label in stats))

    def test_zero_close_timers_are_measurements_and_do_not_leak_between_runs(self):
        interval, fps = window(100, 5000000, 2000, 8)
        a, b = [summarize(group) for group in sessions([
            "[launcher] Play A", interval, close_report(100, 0, 0, 0, 0, 0, 0, "false"), fps,
            interval, close_report(100, 5, 0, 0, 0, 100, 0, "false"),
            "[launcher] Play B", fps, interval, fps,
        ])]
        self.assertEqual(a["Title close samples"], 1)
        self.assertEqual(a["Title close coverage (%)"], 100)
        self.assertEqual(a["Title close total (ms/frame)"], 0)
        self.assertEqual(a["Parallel close requested"], "false")
        self.assertFalse(any("close" in label for label in b))

    def test_submit_and_card_timings_require_matching_busy_windows(self):
        interval, fps = window(100, 5000000, 2000, 8)
        stage = "submission stage totals frames=100 plan_us=100000"
        card = card_line(100, 13, 0, "layer: DLSS Ray Reconstruction 1.234 (1.0, 3.0)")
        stats = summarize([
            stage, card,
            interval, "frame budget frames=100 draws=500", stage, fps, card,
            interval, "submission stage totals frames=99 plan_us=1", fps, card_line(99, 50, 0, ""),
            interval, stage, stage, fps, "unrelated", card,
            interval, card, fps,
            interval, stage,
        ])
        self.assertEqual(stats["Frames"], 300)
        self.assertNotIn("Frames with submit timings", stats)
        self.assertNotIn("Frames with GPU timings", stats)
        self.assertNotIn("Graphics queue (ms/frame)", stats)
        self.assertNotIn("Submit plan (ms/frame)", stats)

    def test_unsent_split_requires_complete_matching_gpu_report(self):
        interval, fps = window(100, 5000000, 2000, 8)
        card = card_line(100, 32, 0, "")
        target = "draws by last stage and live/requested color targets (LARP_CARD_TIMES=rt)"
        split = ("graphics queue unsent intervals (LARP_CARD_TIMES) frames=100 unsent_ms=4.5001 "
                 "before_execute_ms=1 thin_ms=2.5 rest_execute_ms=1 other_ms=0")
        lines = [interval, fps, split, target, card, interval, fps, target, card]
        stats = summarize(lines)
        self.assertEqual(stats["Frames with GPU timings"], 200)
        self.assertEqual(stats["Frames with unsent timings"], 100)
        self.assertEqual(stats["Unsent in deferred translation (ms/frame)"], 2.5)
        for bad in ([split, split], [split.replace("frames=100", "frames=99")],
                    [split.replace("other_ms=0", "other_ms=1")], [split.rsplit(" ", 1)[0]],
                    [split, "unrelated"]):
            stats = summarize([interval, fps, *bad, card])
            self.assertNotIn("Frames with unsent timings", stats)

    def test_overlapping_hitches_and_counters_have_separate_denominators(self):
        stats = summarize([
            "hitch: frame interval draws=11 pso_wait_ms=9",
            "hitch: frame interval draws=1000 pso_wait_ms=0.0 thin_wait_ms=22.0",
            "hitch: frame interval draws=2000 pso_wait_ms=2.0 thin_wait_ms=4.0",
            "send as prepared (x) frames=20 split_calls=0 plan_check_ms_per_frame=0.1 "
            "order_violations=0 sent_with_unsent_dependency=1",
            "send as prepared (x) frames=80 split_calls=1 plan_check_ms_per_frame=0.5",
            "card memory summary budget_samples=100 at_budget_samples=100",
            "DLSS: first frame evaluated",
            "card memory summary budget_samples=40 at_budget_samples=10",
        ])
        self.assertEqual(stats["Logged busy hitches"], 2)
        self.assertEqual(stats["Hitches with pso_wait_ms > 0"], 1)
        self.assertEqual(stats["Median hitch thin_wait_ms"], 13)
        self.assertEqual(stats["Order or dependency violations"], 1)
        self.assertEqual(stats["Split planner (ms/frame)"], 0.5)
        self.assertEqual(stats["DLSS samples at VRAM budget (%)"], 25)

    def test_early_split_counts_use_independent_run_wide_reports(self):
        report = "INFO larp_gpu::host::sendprep: graphics queue early split totals"
        interval, fps = window(100, 4000000, 2000, 8)
        a, b = [summarize(group) for group in sessions([
            "[launcher] Play A",
            f"{report} frames=231.0 probes=5 drained=3 quarter_cuts=1",
            interval, f"{report} frames=37.0 probes=7 drained=4 quarter_cuts=3", fps,
            "send as prepared (x) frames=100 probes=99 drained=99 quarter_cuts=99",
            "[launcher] Play B", f"{report} frames=1.0 probes=0 drained=0 quarter_cuts=0",
        ])]
        self.assertEqual(a["Frames"], 100)
        self.assertEqual(a["Early split reports"], 2)
        self.assertEqual(a["Early split fence probes"], 12)
        self.assertEqual(a["Early split probes caught up"], 7)
        self.assertEqual(a["Early split quarter cuts"], 4)
        self.assertEqual(b["Early split reports"], 1)
        self.assertEqual(b["Early split quarter cuts"], 0)
        self.assertNotIn("Frames", b)

    def test_early_split_counts_require_complete_unambiguous_totals(self):
        prefix = "graphics queue early split totals frames=50 probes=2 drained=1 "
        stats = summarize([*window(50, 2000000, 2000, 8), prefix, prefix + "quarter_cuts=-1",
                           prefix + "quarter_cuts=1 probes=2"])
        self.assertFalse(any(label.startswith("Early split") for label in stats))

    def test_queue_backlog_counts_require_both_counters_and_valid_totals(self):
        old = "graphics queue early split totals frames=50 probes=2 drained=1 quarter_cuts=1"
        self.assertNotIn("Queue backlog probes", summarize([old]))
        stats = summarize([
            old + " backlog_probes=40 backlog_skips=6",
            old + " backlog_probes=4",
            old + " backlog_probes=1 backlog_skips=2",
            old + " backlog_probes=7 backlog_skips=4 backlog_skips=3",
            old + " backlog_probes=15 backlog_skips=0",
        ])
        self.assertEqual(stats["Queue backlog probes"], 55)
        self.assertEqual(stats["Splits avoided for queue backlog"], 6)

    def test_sr_creation_separates_standby_and_ignores_ray_reconstruction(self):
        sr = "DLSS: feature made ray_reconstruction=false"
        stats = summarize([
            sr, sr + " create_us=900000", sr + " standby=true create_us=-50",
            sr + " standby=true create_us=177777",
            "DLSS: feature made ray_reconstruction=true standby=false create_us=900000",
            sr + " standby=false create_us=214015",
            sr + " standby=false create_us=9000",
        ])
        self.assertEqual(stats["Longest SR creation standby (ms)"], 177.777)
        self.assertEqual(stats["Longest SR creation on demand (ms)"], 214.015)

    def test_spare_list_counts_only_cover_complete_matching_busy_windows(self):
        report = "deferred spare host totals frames=50 enabled=true overflow=11 recycled=9 spare_misses=3"
        a, b = window(50, 2000000, 2000, 8)
        c, d = window(50, 2000000, 100, 8)
        e, f = window(51, 2000000, 2000, 8)
        stats = summarize([a, report, b, a, b, a, report, report, b, c, report, d,
                           e, report, f, a, report.split(" spare_misses")[0], b])
        self.assertEqual(stats["Frames with spare list counts"], 50)
        self.assertEqual(stats["Spare list recycling"], "true")
        self.assertEqual(stats["Deferred wrapper overflows/frame"], 0.22)
        self.assertEqual(stats["Spare host lists recycled/frame"], 0.18)
        self.assertEqual(stats["Spare host pool misses/frame"], 0.06)

    def test_partial_startup_and_rollover(self):
        lines = ["2026-12-14T23:59:58Z host pipeline workers: started"]
        self.assertEqual(summarize(lines), {})
        lines.append("2026-12-15T00:00:01.700Z startup queue drained")
        self.assertEqual(summarize(lines), {"Startup queue (s)": 3.7})

    def test_windows_bulk_limits_sum_disjoint_groups_by_phase_and_run(self):
        first, second = [summarize(group) for group in sessions([
            "[launcher] Play A",
            '2026-12-15T00:00:00Z host pipeline workers: started workers=4',
            pressure_report('"startup"', 100, 20, 2, 1, 0),
            '2026-12-15T00:00:08Z startup queue drained',
            pressure_report("render_phases", 20, 500, 1, 2, 2),
            pressure_report("startup", 50, 40, 1, 2, 3),
            pressure_report('"render_phases"', 10, 0, 2, 0, 1),
            "[launcher] Play B",
            pressure_report("startup", 0, 0, 0, 0, 0),
        ])]
        self.assertEqual(first["Startup queue (s)"], 8)
        self.assertEqual(first["Startup bulk groups"], 2)
        self.assertEqual(first["Startup two-worker limit (ms)"], 150)
        self.assertEqual(first["Startup one-worker limit (ms)"], 60)
        self.assertEqual(first["Startup two-worker entries"], 3)
        self.assertEqual(first["Startup one-worker entries"], 3)
        self.assertEqual(first["Startup full recoveries"], 3)
        self.assertEqual(first["Render bulk groups"], 2)
        self.assertEqual(first["Render two-worker limit (ms)"], 30)
        self.assertEqual(first["Render one-worker limit (ms)"], 500)
        self.assertEqual(first["Render two-worker entries"], 3)
        self.assertEqual(first["Render one-worker entries"], 2)
        self.assertEqual(first["Render full recoveries"], 3)
        self.assertEqual(second["Startup bulk groups"], 1)
        self.assertEqual(second["Startup one-worker limit (ms)"], 0)
        self.assertNotIn("Render bulk groups", second)

    def test_windows_bulk_limits_require_complete_scoped_reports(self):
        good = pressure_report("startup", 100, 0, 1, 0, 1)
        self.assertEqual(summarize([
            pressure_report("unrelated", 1, 0, 1, 0, 1),
            good.replace("phase=startup ", ""),
            good.replace("one_worker_entries=0", "one_worker_entries=-1"),
            good.replace("two_worker_limit_ms=100", "two_worker_limit_ms=1.5"),
            good[:-1],
        ]), {})

    def test_launcher_runs_have_independent_windows_profiles_and_queue_timing(self):
        lines = [
            "[launcher] Play • A",
            "[stderr] puffin: puffin build build=\"PUFFIN-BUILD-ID:test1;\"",
            "[stdout] options set: frame_rate=60, reflex=on; fixed by the environment: frame_rate=30",
            "[stderr] 2026-12-14T23:59:58Z host pipeline workers: started workers=4",
            "[stderr] 2026-12-15T00:00:01Z startup queue drained made=100 manifest_skipped=4",
            "[stderr] 2026-12-15T00:00:05Z render phases are built queued_at_its_start=2 ms=5000",
            "render phases cache reuse made_without=5 refused=0",
            "DLSS: first frame evaluated input=1280x720 output=1920x1080",
            "card memory summary budget_samples=50 at_budget_samples=25 budget_mb=5000 card_mb=5120",
            *window(30, 1000000, 2600, 10),
            *window(5, 100000, 1500, 8)[:1],
            "[launcher] Game stopped",
            "[launcher] Play • B",
            "[stderr] puffin: puffin build build=\"PUFFIN-BUILD-ID:test2;\"",
            *window(5, 100000, 1500, 8)[1:],
            "2026-12-15T01:00:00Z host pipeline workers: started workers=2",
            "2026-12-15T01:00:01Z startup queue drained made=80 manifest_skipped=70",
            "2026-12-15T01:04:01Z render phases are built queued_at_its_start=0 ms=2",
            "card memory summary budget_samples=900 at_budget_samples=900",
            *window(24, 1000000, 2000, 20),
        ]
        a, b = [summarize(group) for group in sessions(lines)]
        self.assertEqual((a["Build"], b["Build"]), ("test1", "test2"))
        self.assertEqual((a["Frames"], b["Frames"]), (30, 24))
        self.assertEqual((a["Startup queue (s)"], b["Startup queue (s)"]), (3, 1))
        self.assertEqual((a["Hold after drain (s)"], b["Render hold (ms)"]), (4, 2))
        self.assertNotIn("Hold after drain (s)", b)
        self.assertEqual(a["frame_rate"], "30")
        self.assertEqual(a["DLSS input"], "1280x720")
        self.assertEqual(a["Last VRAM margin (MiB)"], -120)
        self.assertEqual(a["Render made_without"], 5)
        self.assertEqual(b["Queue manifest_skipped"], 70)
        self.assertNotIn("DLSS VRAM samples", b)

    def test_pressure_and_hitch_rates(self):
        stats = summarize([
            *window(1800, 60000000, 7000, 16),
            *(f"hitch: frame interval draws=7000 dt_ms={v} making=0" for v in range(61, 81)),
            "Windows memory Lowest free commit (1 s samples)    2,141 MiB",
            "Windows memory Lowest available RAM (1 s samples)  1,013 MiB",
            "Peak working set MiB 7176",
            "shed DXIL blobs after warmup elapsed_ms=50 freed_mb=20.7",
            "shed DXIL blobs after warmup elapsed_ms=30 freed_mb=12.1",
            "mip handles: concurrent texture requests shared before_reads=3",
            "mip handles: concurrent texture requests shared before_reads=2",
        ])
        self.assertEqual(stats["Busy hitches/min (approx)"], 20)
        self.assertEqual(stats["p95 hitch dt_ms"], 79)
        self.assertEqual(stats["Min free commit (MiB)"], 2141)
        self.assertEqual(stats["Min available RAM (MiB)"], 1013)
        self.assertEqual(stats["Peak working set (MiB)"], 7176)
        self.assertEqual(stats["Longest shader cleanup (ms)"], 50)
        self.assertEqual(stats["Shader bytes released (MiB)"], 32.8)
        self.assertEqual(stats["Shared before_reads"], 5)

    def test_heap_samples_exclude_empty_heaps_shared_slabs_and_pregame(self):
        stats = summarize([
            "card buffer heap space buffer_free_kib=65536 buffer_empty_kib=0 tile_free_kib=0 tile_empty_kib=0",
            "DLSS: first frame evaluated",
            "card buffer heap space buffer_free_kib=8704 buffer_empty_kib=8192 buffer_largest_kib=8192 "
            "tile_free_kib=1536 tile_empty_kib=0",
            "buffer slab usage owned_live_kib=2048 owned_capacity_kib=4096 uploaded_live_kib=0 "
            "uploaded_capacity_kib=1024 shared_live_kib=0 shared_capacity_kib=65536",
            "card memory summary pools=Copies 643, Bind 33 card_mb=4967 budget_mb=5099 "
            "min_headroom_mb=71 moved=1030 moved_mb=53 no_room=2",
            "mip compaction work passes=2 slots=48 refreshed=2 examined=5 candidates=4 prioritized=3",
            "mip compaction work passes=1 slots=24 refreshed=1 examined=4 candidates=3 prioritized=1",
            "card memory summary pools=Bind 18, Copies 949 card_mb=5663 budget_mb=5096 "
            "min_headroom_mb=-702 moved=10627 moved_mb=1213 no_room=440",
            "hitch: frame interval draws=2000 thin_wait_ms=7 thin_inline_ms=4 thin_sleep_ms=2.5",
            "hitch: frame interval draws=5000 thin_wait_ms=10",  # older timer layout
        ])
        self.assertEqual(stats["Mean free in partial card heaps (MiB)"], 2)
        self.assertEqual(stats["Last empty card heaps (MiB)"], 8)
        self.assertEqual(stats["Last largest buffer span (MiB)"], 8)
        self.assertEqual(stats["Last live copy slabs (MiB)"], 2)
        self.assertEqual(stats["Last copy slab capacity (MiB)"], 5)
        self.assertEqual(stats["Mean unused copy slab capacity (MiB)"], 3)
        self.assertEqual(stats["Mean unused pooled copy capacity (MiB)"], 3)
        self.assertEqual(stats["First Copies sample (MiB)"], 643)
        self.assertEqual(stats["Last Copies sample (MiB)"], 949)
        self.assertEqual(stats["Lowest VRAM margin (MiB)"], -702)
        self.assertEqual(stats["Last compaction moved (cumulative)"], 10627)
        self.assertEqual(stats["Mip examined per scan"], 3)
        self.assertEqual(stats["Mip candidates prioritized"], 4)
        self.assertEqual(stats["Median hitch thin_inline_ms"], 4)
        self.assertEqual(stats["Median hitch thin_sleep_ms"], 2.5)

    def test_object_heaps_count_with_slabs_only_in_matching_samples(self):
        stats = summarize([
            "card buffer heap space object_grows=1 object_live_kib=0 object_capacity_kib=16384",
            *window(120, 5000000, 3100, 12),
            "card buffer heap space object_grows=4 object_live_kib=4096 object_capacity_kib=16384",
            "buffer slab usage owned_live_kib=2048 owned_capacity_kib=4096 "
            "uploaded_live_kib=1024 uploaded_capacity_kib=2048",
            # No heap report for this sample. Do not pair it with the previous one.
            "buffer slab usage owned_live_kib=0 owned_capacity_kib=16384 "
            "uploaded_live_kib=0 uploaded_capacity_kib=0",
            "card buffer heap space buffer_free_kib=1024 buffer_empty_kib=0 tile_free_kib=0 "
            "tile_empty_kib=0 object_grows=7 object_live_kib=14336 object_capacity_kib=32768 "
            "object_empty_kib=16384 object_largest_kib=16384",
            "buffer slab usage owned_live_kib=1024 owned_capacity_kib=2048 "
            "uploaded_live_kib=0 uploaded_capacity_kib=0",
        ])
        self.assertEqual(stats["New object heaps between samples"], 3)
        self.assertEqual(stats["Last live object buffers (MiB)"], 14)
        self.assertEqual(stats["Last object heap capacity (MiB)"], 32)
        self.assertEqual(stats["Last empty object heaps (MiB)"], 16)
        self.assertEqual(stats["Last largest object span (MiB)"], 16)
        self.assertEqual(stats["Mean unused object heap capacity (MiB)"], 15)
        self.assertEqual(stats["Mean unused pooled copy capacity (MiB)"], 17)
        self.assertEqual(stats["Mean free in partial card heaps (MiB)"], 3)
        self.assertEqual(stats["Last empty card heaps (MiB)"], 16)

    def test_pool_capacity_and_partial_free_exclude_empty_heaps(self):
        sample = 'host buffer heap space kind="readback" capacity_kib=131072 free_kib=88064 empty_kib=65536 largest_kib=65536'
        stats = summarize([
            sample + " grows=8",
            *window(120, 5000000, 3100, 12),
            sample + " grows=10",
            sample + " grows=11",
            sample.replace("88064", "10") + " grows=12",
            sample.replace("readback", "shared"),
            "card buffer heap space buffer_capacity_kib=65536 buffer_compact_grows=0",
            "card buffer heap space buffer_capacity_kib=81920 buffer_compact_grows=1",
        ])
        self.assertEqual(stats["Last readback heap capacity (MiB)"], 128)
        self.assertEqual(stats["Last free in partial readback heaps (MiB)"], 22)
        self.assertEqual(stats["Last empty readback heaps (MiB)"], 64)
        self.assertEqual(stats["New readback heaps between samples"], 1)
        self.assertNotIn("Last shared heap capacity (MiB)", stats)
        self.assertEqual(stats["Last buffer heap capacity (MiB)"], 80)
        self.assertEqual(stats["New compact buffer heaps between samples"], 1)

    def test_growth_uses_deltas_and_ignores_resets_and_single_samples(self):
        stats = summarize([
            "card buffer heap space buffer_grows=12",
            *window(120, 5000000, 3100, 12),
            "card buffer heap space buffer_grows=36 tile_grows=22",
            "buffer slab usage slab_grows=50",
            "card buffer heap space buffer_grows=43 tile_grows=18",
            "card buffer heap space buffer_grows=44 tile_grows=23",
        ])
        self.assertEqual(stats["New buffer heaps between samples"], 8)
        self.assertNotIn("New tile heaps between samples", stats)
        self.assertNotIn("New slab heaps between samples", stats)

    def test_optional_storage_is_per_volume_and_limited_to_matched_samples(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "memory-storage.csv"
            path.write_text(
                "utc,pid,private_mib,working_set_mib,available_ram_mib,free_commit_mib,"
                "system_free_bytes,system_pagefile_bytes\n"
                "2026-12-15T00:00:00Z,1,7,5,6,4,1,80000000000\n"
                "2026-12-15T00:00:01Z,1,7,5,6,4,50000000000,12884901888\n"
                "2026-12-15T00:00:02Z,1,7,5,6,4,41910000000,20971520000\n"
                "2026-12-15T00:00:03Z,1,7,5,6,2,unavailable,\n",
                encoding="utf-8",
            )
            samples = list(memory_samples(path.parent))
        lines = ["2026-12-15T00:00:01Z start", "2026-12-15T00:00:03Z end"]
        stats = summarize(lines, memory=samples)
        self.assertEqual(stats["Min free on Windows volume (GB)"], 41.91)
        self.assertEqual(stats["Min Windows volume pagefile (GB)"], 12.88)
        self.assertEqual(stats["Max Windows volume pagefile (GB)"], 20.97)
        self.assertEqual(stats["Sampled min free commit (MiB)"], 2)
        self.assertNotIn("Min free on Windows volume (GB)", summarize(lines, memory=samples[-1:]))

    def test_memory_samples_only_match_one_process_in_the_window(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "memory-test.csv"
            path.write_text(
                "utc,pid,private_mib,working_set_mib,available_ram_mib,free_commit_mib\n"
                "2026-12-14T23:59:58+00:00,1,9000,8500,20,40\n"
                "2026-12-14T23:59:59+00:00,2,4000,4800,1800,2000\n"
                "2026-12-15T01:00:01+01:00,2,3700,5100,2000,2300\n"
                "2026-12-15T00:00:02+00:00,2,3900,5400,1600,2300\n"
                "2026-12-15T00:00:02+00:00,2,3900",
                encoding="utf-8",
            )
            samples = list(memory_samples(path.parent))
        lines = [
            "2026-12-14T23:59:59Z host pipeline workers: started",
            "2026-12-15T00:00:00Z DLSS: first frame evaluated",
            "2026-12-15T00:00:02Z end",
        ]
        stats = summarize(lines, memory=samples)
        self.assertEqual(stats["Windows memory samples"], 3)
        self.assertEqual(stats["Sampled peak private (MiB)"], 4000)
        self.assertEqual(stats["Median private after DLSS (MiB)"], 3800)
        self.assertEqual(stats["Sampled peak resident (MiB)"], 5400)
        self.assertEqual(stats["Sampled min free commit (MiB)"], 2000)
        lines[0] = "2026-12-14T23:59:58Z host pipeline workers: started"
        self.assertNotIn("Windows memory samples", summarize(lines, memory=samples))
