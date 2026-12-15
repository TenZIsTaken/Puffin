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


class TranslationStats(unittest.TestCase):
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

    def test_partial_startup_and_rollover(self):
        lines = ["2026-12-14T23:59:58Z host pipeline workers: started"]
        self.assertEqual(summarize(lines), {})
        lines.append("2026-12-15T00:00:01.700Z startup queue drained")
        self.assertEqual(summarize(lines), {"Startup queue (s)": 3.7})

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
        self.assertEqual(stats["First Copies sample (MiB)"], 643)
        self.assertEqual(stats["Last Copies sample (MiB)"], 949)
        self.assertEqual(stats["Lowest VRAM margin (MiB)"], -702)
        self.assertEqual(stats["Last compaction moved (cumulative)"], 10627)
        self.assertEqual(stats["Mip examined per scan"], 3)
        self.assertEqual(stats["Mip candidates prioritized"], 4)
        self.assertEqual(stats["Median hitch thin_inline_ms"], 4)
        self.assertEqual(stats["Median hitch thin_sleep_ms"], 2.5)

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
