"""Runner checks use temporary stand-ins only. No game or Wine required."""
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import benchmark_drive
import cpu_workers
import driving
import memory
import pipelines
import puffin


class DriveTests(unittest.TestCase):
    def test_graphics_matrix_always_uses_the_same_snapshot_and_resolution(self):
        for case in benchmark_drive.CASES:
            cmd = benchmark_drive.command("fixed", case, Path("/test/road.txt"))
            self.assertEqual(cmd[1:6], ["play", "--reference-save", "fixed", "--input-script", "/test/road.txt"])
            self.assertEqual(cmd[cmd.index("--resolution") + 1], "1920x1080")
            self.assertEqual(cmd[cmd.index("--scaling-mode") + 1], "2/3")
            self.assertEqual(cmd[cmd.index("--texture-detail") + 1], "0")
            self.assertEqual(cmd[cmd.index("--metal-mode") + 1], case[-1])
            self.assertEqual("2x" in cmd, case == "fg4")
            self.assertEqual("mullion" in cmd, case.startswith("mullion"))
            self.assertEqual("metalfx" in cmd, case.startswith("f"))

    def test_metalfx_only_counts_whole_meter_intervals_in_drive(self):
        def meter(end, real, generated):
            return (f"2026-01-01T00:00:{end:02d}.000000Z  INFO MetalFX frame pacing "
                    f"game_frames={real} seconds=1.0 real_presents={real} generated_presents={generated} "
                    "evaluation_failures=0 warmup_frames=1 present_errors=0 no_inputs=0 no_camera=0 active=true")
        lines = [meter(1, 99, 0), meter(2, 20, 19), meter(3, 22, 21), meter(4, 70, 0)]
        start = memory.timestamp(lines[0])
        report = pipelines.metalfx_pacing(lines, start, 2)
        self.assertIn("21.00 rendered FPS", report)
        self.assertIn("42 real + 40 generated = 41.00 successful presents/s", report)
        self.assertIn("2 warm-up", report)
        self.assertIsNone(pipelines.metalfx_pacing(lines, start + 0.5, 1))

    def test_speed_windows_require_recent_pre_frame_samples_in_play(self):
        def sample(v, enabled="true", cinematic="false"):
            return pipelines.SPEED.search(
                f"Mac title streaming speed speed={v} threshold=28 demotion_enabled={enabled} "
                f"at_speed={'true' if v >= 28 else 'false'} cinematic={cinematic}")
        samples = [(1, sample(14)), (2, sample(28)), (5, sample(40, cinematic="true")),
                   (6, sample(35, enabled="false")), (7, sample(13))]
        intervals = [(0.9, 200, 70), (2.1, 300, 80), (2.2, 100, 50),
                     (4, 120, 30), (5.5, 150, 30), (6.5, 180, 40), (7.5, 200, 10)]
        rest, low, mid, high = pipelines.speed_windows(samples, intervals)
        self.assertIn("frames 0,", rest)
        self.assertIn("frames 1, 0.20 s, 1 over 100 ms (0 with", low)
        self.assertIn("frames 1, 0.30 s, 1 over 100 ms (1 with", mid)
        self.assertIn("frames 1, 0.10 s, 0 over 100 ms (0 with", high)

    def test_first_use_comparison_requires_same_base_on_both_sides(self):
        def trace(wait):
            return pipelines.FIRST.search(
                f'pipeline: first use timing frame=5 source="none" prior="none" ready=false '
                f'lead_us=0 wait_us={wait} make_us=2000 available=true')
        a, b = [{"same": trace(wait), only: trace(555000)} for wait, only in [(2800, "a"), (400, "b")]]
        report = pipelines.shared_waits([a, b])
        self.assertIn("1 common", report)
        self.assertIn("sum 2.8 ms", report)
        self.assertIn("sum 0.4 ms", report)
        self.assertNotIn("555", report)

    def test_pipeline_window_counts_whole_frames_separately_from_worker_wait(self):
        def log(s, event):
            return f"2026-01-01T00:00:{s:02d}.000000Z  INFO {event}"
        frame = "hitch: frame interval exceeded threshold dt_ms=1000 prep_ms=2 pso_wait_ms={0} draws=42"
        hit = "first draw used a predicted pipeline"
        lines = [log(0, hit), log(1, memory.DRIVER), log(2, frame.format(3000)), log(2, hit),
                 log(2, 'pipeline: first use timing frame=2 source="record" prior="idle" '
                        'ready=true lead_us=1200 wait_us=0 make_us=760 available=true'),
                 log(2, 'pipeline: host creation kind="mesh" us=1234'),
                 log(2, 'Mac title streaming speed speed=10.2 threshold=8 at_speed=true cinematic=true')]
        lines += [log(2, "Mac swap chain present generated=true"), log(3, "Mac swap chain present generated=false")]
        lines += [log(s, frame.format(0)) for s in range(3, 7)] + [log(7, hit)]
        report = pipelines.analyze(lines, 5)
        self.assertIn("1 real + 1 generated, 0.40 presents/s", report)
        self.assertIn("1 over 100 ms, 0 under 5 ms", report)
        self.assertEqual(report, pipelines.analyze(lines, 5, require_generation=True))
        real_only = [line for line in lines if "generated=true" not in line]
        with self.assertRaisesRegex(ValueError, "No successful generated"):
            pipelines.analyze(real_only + [log(9, "Mac swap chain present generated=true")], 5,
                              require_generation=True)
        with self.assertRaisesRegex(ValueError, "No successful real"):
            pipelines.analyze([line for line in lines if "generated=false" not in line], 5, require_presents=True)
        self.assertIn("1 (1000.0 ms of frames), other: 4", report)
        self.assertIn("3000.0 ms, prediction hits 1", report)
        self.assertIn("record first uses 1, ready 1, median lead 1.20 ms", report)
        self.assertIn("1/1 samples eligible", report)
        self.assertIn("longest 1.2 ms", report)
        with self.assertRaisesRegex(ValueError, "Incomplete"):
            pipelines.analyze(lines[:2] + lines[3:], 5)

    def test_memory_window_excludes_partial_frames_and_loading_unlock(self):
        def log(s, event):
            return f"2026-01-01T00:00:{s:02d}.000000Z  INFO {event}"
        frame = "hitch: frame interval exceeded threshold dt_ms=40 prep_ms=2 pso_wait_ms=0 draws=42"
        lines = [log(0, memory.LOCK + "false"), log(1, memory.FOOT), log(2, memory.LOCK + "false"),
                 log(2, frame), log(3, "streaming pressure: details reduced to level 2 of 4"),
                 log(4, frame), log(5, "card's own memory in use 6333"), log(8, memory.DRIVER)]
        start, frames, cards, levels, motion = memory.window(lines, "world", 5)
        self.assertFalse(motion)
        self.assertEqual(start, memory.timestamp(lines[2]))
        self.assertEqual((frames, cards, levels), ([(40, 0, 42)], [6333], [2]))
        with self.assertRaisesRegex(ValueError, "Interrupted"):
            memory.window(lines, "world", 10)
        with self.assertRaisesRegex(ValueError, "No complete"):
            memory.window(lines, "drive", 10)

    def test_motion_excludes_partial_samples_and_script_abort_invalidates_drive(self):
        def log(s, event):
            return f"2026-01-01T00:00:{s:02d}.000000Z  INFO {event}"
        move = "Mac camera motion distance=12.06 seconds=1.005"
        lines = [log(1, memory.DRIVER), log(2, move), log(4, move), log(7, "input script: stopped")]
        self.assertEqual(memory.window(lines, "drive", 5)[-1], [(12.06, 1.005)])
        with self.assertRaisesRegex(ValueError, "Interrupted"):
            memory.window(lines, "drive", 10)

    def test_memory_report_checks_coverage_and_page_size(self):
        with tempfile.TemporaryDirectory() as work:
            log = Path(work) / "play.log"
            at = "2026-01-01T00:00:"
            lines = [f"{at}00.000000Z {memory.DRIVER}"]
            for i in range(1, 101):
                lines.append(f"{at}{i // 20:02d}.{(i % 20) * 50000:06d}Z "
                             "hitch: frame interval dt_ms=50 pso_wait_ms=0 draws=42")
            lines.append(f"{at}06.000000Z done")
            log.write_text("\n".join(lines))
            csv = log.with_suffix(".csv")
            start = memory.timestamp(lines[0])
            samples = ["unix_s,footprint,peak,swap_used,swapins,swapouts,decompressions,page_size"]
            for i in range(6):
                samples.append(f"{start+i},1048576,2097152,0,0,{64*i},0,16384")
            csv.write_text("\n".join(samples))
            stats = memory.compare(log, "drive", 5)
            self.assertIn("20.00 FPS", stats)
            self.assertIn("window in/out 0/5 MiB", stats)
            csv.write_text("\n".join(samples[:2] + samples[-2:]))
            with self.assertRaisesRegex(ValueError, "Incomplete"):
                memory.compare(log, "drive", 5)

    def test_only_complete_reports_during_drive(self):
        def log(s, event):
            return f"2026-01-01T00:00:{s:02d}.000000Z  INFO {event}"
        report = "times between presents over 90 frames: median 50, longest 123.5; total interval 5000000 us"
        hitch = "hitch: frame interval exceeded threshold dt_ms=123.5 prep_ms=3 pso_wait_ms=13"
        lines = [log(2, "active pad sources seat=Driver"), log(4, hitch), log(5, report),
                 log(6, hitch), log(7, "Mac preload: first draw used a predicted pipeline"),
                 log(10, report), log(12, hitch), log(13, "active pad sources seat=None"), log(15, report)]
        self.assertEqual(driving.sample(lines),
                         "1/12 reports, 90 frames over 5.00 s, 18.00 FPS, longest 123.5 ms, "
                         "1 over 100 ms, 1 of those with pipeline waits over 10 ms, 1 prediction used")
        self.assertEqual(driving.sample(lines[:3]), "No complete driving interval.")


class WorkerDefaultsTests(unittest.TestCase):
    original = {"LARP_PIPELINE_WORKERS": "4", "LARP_IN_WORLD_PIPELINE_WORKERS": "2",
                "LARP_DSTORAGE_WORKERS": "4"}
    m6 = """hw.physicalcpu: 12
hw.nperflevels: 3
hw.perflevel0.name: Super
hw.perflevel0.physicalcpu: 2
hw.perflevel1.name: Performance
hw.perflevel1.physicalcpu: 4
hw.perflevel2.name: Efficiency
hw.perflevel2.physicalcpu: 6
"""

    def test_three_core_classes_size_workers_without_binding_threads(self):
        with patch.object(subprocess, "check_output", return_value=self.m6) as query, \
                patch.object(sys, "stdout", new_callable=io.StringIO) as output:
            workers = cpu_workers.worker_defaults()
        self.assertEqual(query.call_args.args[0][0], "/usr/sbin/sysctl")
        self.assertIn("hw.perflevel2.physicalcpu", query.call_args.args[0])
        self.assertEqual(workers, {**self.original, "LARP_THIN_THREADS": "6"})
        self.assertIn("2 Super, 4 Performance, 6 Efficiency", output.getvalue())

    def test_two_core_classes_and_smaller_macs(self):
        for fast, efficient, updates in [
            (4, 4, {}),
            (6, 4, {"LARP_THIN_THREADS": "5"}),
            (16, 8, {"LARP_THIN_THREADS": "8"}),
        ]:
            topology = (f"hw.physicalcpu: {fast + efficient}\nhw.nperflevels: 2\n"
                        f"hw.perflevel0.name: Performance\nhw.perflevel0.physicalcpu: {fast}\n"
                        f"hw.perflevel1.name: Efficiency\nhw.perflevel1.physicalcpu: {efficient}\n")
            with self.subTest(fast=fast, efficient=efficient), \
                    patch.object(sys, "stdout", new_callable=io.StringIO), \
                    patch.object(subprocess, "check_output", return_value=topology):
                self.assertEqual(cpu_workers.worker_defaults(), {**self.original, **updates})

    def test_missing_or_inconsistent_topology_keeps_existing_limits(self):
        for output in ("", "hw.nperflevels: 1\nhw.physicalcpu: 12", self.m6.replace("12", "10"),
                       self.m6.replace("Super", "Performance"), self.m6.replace("Super", "Unknown"),
                       self.m6.replace("physicalcpu: 2", "physicalcpu: invalid")):
            with self.subTest(output=output), patch.object(subprocess, "check_output", return_value=output):
                self.assertEqual(cpu_workers.worker_defaults(), self.original)
        for error in (FileNotFoundError(), subprocess.TimeoutExpired("sysctl", 2),
                      subprocess.CalledProcessError(1, "sysctl")):
            with self.subTest(error=error), patch.object(subprocess, "check_output", side_effect=error):
                self.assertEqual(cpu_workers.worker_defaults(), self.original)


class RunnerTests(unittest.TestCase):
    def test_launcher_info_checks_only_the_selected_driver_history_without_running_wine(self):
        state = self.base / "state"
        driver = {"LARP_D3DMETAL_VERSION": "test", "D3DM_MTL4": "1"}
        (self.base / "puffin.exe").touch()
        with patch.object(puffin, "OUT", self.base), \
                patch.object(puffin, "runtime", return_value=(None, state, driver, None)) as runtime, \
                patch.object(sys, "argv", ["puffin.py", "launcher-info", str(self.exe.parent)]), \
                patch.object(puffin, "run_windows") as run:
            for mode in ("0", "1"):
                history = state / "cache" / f"d3dmetal-test-{mode}" / "pipelines/drawn-pipelines.txt"
                history.parent.mkdir(parents=True)
                history.touch()
                with patch.object(sys, "stdout", new_callable=io.StringIO) as output:
                    puffin.main()
                    self.assertEqual(json.loads(output.getvalue()), {
                        "gameDir": str(self.exe.parent), "driver": "test", "hasHistory": mode == "1",
                        "hasHistory3": True, "hasHistory4": mode == "1", "metalfx": False, "metalfxFg": False})
            runtime.assert_called_with(False)
            self.exe.write_bytes(b"unsupported")
            with self.assertRaisesRegex(ValueError, "Unsupported executable"):
                puffin.main()
            run.assert_not_called()

    def test_launcher_info_requires_a_built_runtime(self):
        with patch.object(puffin, "OUT", self.base), \
                patch.object(puffin, "runtime", return_value=(None, self.base, {}, None)), \
                self.assertRaisesRegex(ValueError, "start-macos.sh build"):
            puffin.launcher_info(None)

    def test_reference_session_restarts_from_same_data_after_a_failed_run(self):
        state = self.base/"state"
        snapshot = state/"backups"/"driving"
        (snapshot/"storage").mkdir(parents=True)
        (snapshot/"settings.ini").write_text("settings")
        (snapshot/"saves").mkdir()
        (snapshot/"saves"/"manifest").write_bytes(b"reference")
        ctx = (None, state, {"LARP_DATA_DIR": "normal", "LARP_CACHE_DIR": "shared"}, None)
        for fail in [True, False]:
            with self.subTest(fail=fail), patch.object(sys, "stdout", new_callable=io.StringIO):
                try:
                    with puffin.reference_profile(ctx, "driving") as active:
                        scratch, = state.glob("test-drive-*")
                        self.assertEqual(active[2]["LARP_DATA_DIR"], puffin.windows(scratch))
                        self.assertEqual(active[2]["LARP_CACHE_DIR"], "shared")
                        root = scratch / puffin.TITLE_ID
                        self.assertEqual((root/"saves"/"manifest").read_bytes(), b"reference")
                        self.assertTrue((root/"storage").is_dir())
                        self.assertEqual((root/"settings.ini").read_text(), "settings")
                        (root/"saves"/"manifest").write_bytes(b"autosave")
                        if fail:
                            raise RuntimeError("failed run")
                except RuntimeError:
                    if not fail:
                        raise
                self.assertFalse(scratch.exists())
                self.assertEqual(ctx[2]["LARP_DATA_DIR"], "normal")
                self.assertEqual((snapshot/"saves"/"manifest").read_bytes(), b"reference")

    def test_external_snapshot_stays_read_only_and_profile_local(self):
        state = self.base / "puffin"
        state.mkdir()
        root = self.base / "old installation" / "backups"
        snapshot = root / "reference"
        (snapshot / "storage").mkdir(parents=True)
        (snapshot / "saves").mkdir()
        (snapshot / "settings.ini").touch()
        original = snapshot / "saves" / "manifest"
        original.write_bytes(b"reference")
        ctx = (None, state, {}, None)
        with patch.dict(puffin.os.environ, PUFFIN_REFERENCE_ROOT=str(root)), patch.object(sys, "stdout", io.StringIO()):
            with puffin.reference_profile(ctx, "reference") as active:
                scratch, = state.glob("test-drive-*")
                self.assertEqual(active[2]["LARP_DATA_DIR"], puffin.windows(scratch))
                (scratch / puffin.TITLE_ID / "saves" / "manifest").write_bytes(b"updated")
            self.assertEqual(original.read_bytes(), b"reference")
            self.assertFalse(scratch.exists())
            with self.assertRaises(ValueError), puffin.reference_profile(ctx, "../reference"):
                self.fail("unexpected traversal")
            (root / ".larp-root").touch()
            with self.assertRaisesRegex(ValueError, "outside source"), puffin.reference_profile(ctx, "reference"):
                self.fail("unexpected source access")

    def test_reference_session_refuses_missing_or_linked_data(self):
        state = self.base/"state"
        snapshot = state/"backups"/"driving"
        (snapshot/"storage").mkdir(parents=True)
        (snapshot/"settings.ini").touch()
        (snapshot/"saves").mkdir()
        (snapshot/"saves"/"manifest").symlink_to(snapshot/"settings.ini")
        for name in ("../data", "", "absent", "driving"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                with puffin.reference_profile((None, state, {}, None), name):
                    self.fail("expected a complete, isolated snapshot")
        self.assertFalse(list(state.glob("test-drive-*")))

    def test_pipeline_prefix_is_isolated_and_rejects_incomplete_records(self):
        state = self.base / "state"
        env = {"LARP_D3DMETAL_VERSION": "test", "D3DM_MTL4": "0", "LARP_CACHE_DIR": "normal"}
        ctx = None, state, env, None
        cache = state / "cache" / "d3dmetal-test-0"
        src = cache / "pipelines"
        src.mkdir(parents=True)
        (cache / "shaders").mkdir()
        (src / "created-shaders.bin").write_bytes(b"shaders")
        draw = b"1" * 32 + b"\n"
        (src / "drawn-pipelines.txt").write_bytes(draw * 2)
        one = b"abcdefgh" + (4).to_bytes(4, "little") + b"test"
        (src / "created-pipelines.bin").write_bytes(one + (5).to_bytes(4, "little") + b"torn")
        with patch.object(sys, "stdout", new_callable=io.StringIO), puffin.pipeline_profile(ctx, (1, 0, 1)) as active:
            tmp, = state.glob("test-pipelines-*")
            self.assertEqual(active[2]["LARP_CACHE_DIR"], puffin.windows(tmp))
            self.assertEqual((tmp / "shaders").resolve(), cache / "shaders")
            self.assertEqual((tmp / "pipelines/created-pipelines.bin").read_bytes(), one)
            self.assertEqual((tmp / "pipelines/drawn-pipelines.txt").read_bytes(), draw)
            (tmp / "pipelines/drawn-pipelines.txt").write_bytes(b"test")
        for limits in [(1, 0, 2), (3, 0, 1), (-1, 0, 1)]:
            with self.assertRaises(ValueError), puffin.pipeline_profile(ctx, limits):
                self.fail("invalid history")
        self.assertEqual((src / "drawn-pipelines.txt").read_bytes(), draw * 2)
        self.assertFalse(list(state.glob("test-pipelines-*")))

    def test_streaming_and_scene_defaults_allow_independent_comparisons(self):
        info = puffin.plistlib.dumps({"CFBundleShortVersionString": "test"})
        workers = {"LARP_PIPELINE_WORKERS": "4", "LARP_IN_WORLD_PIPELINE_WORKERS": "2",
                   "LARP_DSTORAGE_WORKERS": "3", "LARP_THIN_THREADS": "6"}
        with patch.object(puffin, "TOOLS", self.base / "tools"), \
                patch.object(cpu_workers, "worker_defaults", return_value=workers), \
                patch.object(Path, "is_file", lambda path: path.name != puffin.TITLE), \
                patch.object(Path, "read_bytes", return_value=info), \
                patch.object(puffin.setup, "digest", return_value=puffin.setup.FXC_SHA), \
                patch.object(sys, "stdout", new_callable=io.StringIO), \
                patch.dict(puffin.os.environ, {}, clear=True):
            defaults = puffin.runtime(False)[2]
            self.assertEqual(defaults["LARP_RESOLUTION"], "1280x720")
            self.assertEqual(defaults["LARP_SCALING_MODE"], "1/1")
            self.assertEqual(defaults["LARP_MACOS_BUNDLED_SHADERS"], "1")
            self.assertEqual(defaults["LARP_MACOS_PRELOAD_EXTRA"], "320")
            self.assertEqual(defaults["LARP_MACOS_PRELOAD_RANK"], "1")
            self.assertEqual(defaults["LARP_MACOS_PSO_HINTS"], "1")
            self.assertEqual(defaults["LARP_MACOS_PSO_LATE"], "64")
            self.assertNotIn("LARP_PSO_HINT_TRACE", defaults)
            for key in ("LARP_DRAW_SCALE", "LARP_TRAFFIC_DENSITY", "LARP_CROWD_DENSITY"):
                self.assertNotIn(key, defaults)
            self.assertEqual(defaults["LARP_THIN_EARLY_PRIORITY"], "1")
            compare = {"LARP_MACOS_PRELOAD_EXTRA": "0", "LARP_DRAW_SCALE": "100%", "LARP_THIN_EARLY_PRIORITY": "0"}
            compare.update(LARP_MACOS_RECLAIM="0", LARP_MACOS_SMALL_HEAPS="0", LARP_MACOS_SHARE_STATES="0")
            compare.update(LARP_MACOS_LAZY_ALIAS="0", LARP_MACOS_SMALL_SLABS="1",
                           LARP_TEX_BLOCK_MB="16", LARP_MIPS_READ_POOL_MB="64")
            for key in ("LARP_MACOS_SMALL_HEAPS", "LARP_MACOS_LAZY_ALIAS"):
                self.assertEqual(defaults[key], "1")
            for key in ("LARP_MACOS_RECLAIM", "LARP_MACOS_SMALL_SLABS", "LARP_MIPS_READ_POOL_MB"):
                self.assertNotIn(key, defaults)
            with patch.dict(puffin.os.environ, compare):
                self.assertEqual(puffin.runtime(False)[2], {**defaults, **compare})
            for key, value in workers.items():
                self.assertEqual(defaults[key], value)
                with patch.dict(puffin.os.environ, {key: "1"}):
                    self.assertEqual(puffin.runtime(False)[2], {**defaults, key: "1"})
            self.assertEqual(defaults["LARP_COMPACT_TEXTURES"], "worker")
            self.assertNotIn("LARP_OBJECT_DIRECT", defaults)
            for key in ("LARP_MACOS_DESPECKLE", "LARP_HEAP_DIRECT"):
                self.assertEqual(defaults[key], "1")
                with patch.dict(puffin.os.environ, {key: "0", "LARP_VIEW_JOIN": "1"}):
                    self.assertEqual(puffin.runtime(False)[2], {**defaults, key: "0"})

    def test_lighting_requires_every_shape_and_a_single_success(self):
        lines = [
            b"Lighting views: 256 sampled pixels matched (2D)",
            b"Lighting views: 256 sampled pixels matched (2D + render target)",
            b"Lighting views: 256 sampled pixels matched (four mips)",
            b"Lighting views: 1024 sampled pixels matched (volume)",
            b"Lighting views: 384 sampled pixels matched (cube)",
            b"Packed lighting passed",
        ]
        self.assertTrue(puffin.verified_lighting(b"\r\n".join(lines)))
        for i in range(len(lines)):
            self.assertFalse(puffin.verified_lighting(b"\n".join(lines[:i] + lines[i + 1:])))
        self.assertFalse(puffin.verified_lighting(b"\n".join(lines + lines[-1:])))

    def test_failed_probe_never_enables_lighting(self):
        ctx = (None, self.base, {"LARP_MACOS_LIGHTING_VIEWS": "extended"})
        with patch.dict(puffin.os.environ, {"LARP_MACOS_LIGHTING_VIEWS": "extended"}), \
                patch.object(puffin, "runtime", return_value=(None, self.base, {})), \
                patch.object(puffin, "run_windows", side_effect=subprocess.TimeoutExpired("probe", 25)), \
                patch.object(sys, "stderr", new_callable=io.StringIO) as error:
            puffin.check_lighting(ctx)
        self.assertIn("Using texture copies", error.getvalue())
        self.assertNotIn("LARP_MACOS_LIGHTING_VIEWS", ctx[2])

    def test_lighting_opt_out_removes_previous_success(self):
        ctx = (None, self.base, {"LARP_MACOS_LIGHTING_VIEWS": "extended"})
        with patch.dict(puffin.os.environ, {"LARP_MACOS_LIGHTING_VIEWS": "0"}), \
                patch.object(puffin, "runtime") as runtime:
            puffin.check_lighting(ctx)
        runtime.assert_not_called()
        self.assertNotIn("LARP_MACOS_LIGHTING_VIEWS", ctx[2])

    def test_offline_pipelines_probe_graphics_without_running_title(self):
        state = self.base / "local"
        state.mkdir()
        ctx = None, state, {}, None
        with patch.object(puffin, "runtime", return_value=ctx), \
                patch.object(puffin, "launch_windows") as launch, \
                patch.object(puffin, "check_lighting") as probe, \
                patch.object(sys, "argv", ["puffin.py", "prepare-pipelines", "--limit", "1000"]):
            puffin.main()
            probe.assert_called_once_with(ctx)
            self.assertEqual(launch.call_args.args[2:],
                             ("prepare-pipelines", puffin.windows(self.exe.parent), "--limit", "1000"))
            self.assertIsNone(launch.call_args.kwargs["timeout"])

    def test_dual_source_only_warms_offline_pipelines(self):
        args = ["puffin.py", "prepare-pipelines", "--dual-source", "--limit", "123"]
        with patch.object(sys, "argv", args), patch.object(puffin, "runtime"), \
                patch.object(puffin, "run_windows") as run:
            puffin.main()
            run.assert_called_once()
            self.assertEqual(run.call_args.args[2:],
                             ("prepare-pipelines", puffin.windows(self.exe.parent), "--limit", "123", "--dual-source"))

    def test_dual_source_rejects_other_commands_before_launch(self):
        for action in ("play", "prepare", "bind", "test"):
            with self.subTest(action=action), patch.object(puffin, "runtime") as runtime, \
                    patch.object(sys, "argv", ["puffin.py", action, "--dual-source"]), \
                    patch.object(sys, "stderr", new_callable=io.StringIO) as error:
                with self.assertRaises(SystemExit):
                    puffin.main()
                self.assertIn("--dual-source requires prepare-pipelines", error.getvalue())
                runtime.assert_not_called()

    def test_graphics_flags_override_runtime_for_play_and_preparation(self):
        flags = ["--resolution", "1280x720", "--scaling-mode", "1/1", "--display-mode", "borderless",
                 "--frame-rate", "40", "--texture-detail", "0", "--motion-blur", "on",
                 "--depth-of-field", "on", "--despeckle", "0", "--perf-overlay", "1"]
        expected = {"LARP_RESOLUTION": "1280x720", "LARP_SCALING_MODE": "1/1", "LARP_DISPLAY_MODE": "borderless",
                    "LARP_FRAME_RATE": "40", "LARP_TEXTURE_DETAIL": "0", "LARP_MOTION_BLUR": "on",
                    "LARP_DEPTH_OF_FIELD": "on", "LARP_MACOS_DESPECKLE": "0", "LARP_PERF_OVERLAY": "1",
                    "LARP_UPSCALER": "off", "LARP_FRAME_GENERATION": "off", "D3DM_ENABLE_METALFX": "0"}
        for action in ("play", "prepare", "prepare-pipelines"):
            ctx = None, self.base, dict.fromkeys(expected, "inherited"), None
            with self.subTest(action=action), patch.object(puffin, "runtime", return_value=ctx), \
                    patch.object(sys, "argv", ["puffin.py", action, str(self.exe), *flags]), \
                    patch.object(sys, "stdout", new_callable=io.StringIO) as output, \
                    patch.object(puffin, "run_windows") as run:
                puffin.main()
                self.assertEqual(run.call_args.args[0][2], expected)
                self.assertNotIn("--resolution", run.call_args.args)
                self.assertIn("resolution=1280x720 scaling-mode=1/1", output.getvalue())

    def test_larger_outputs_use_temporal_upscaling_even_with_native_shell_default(self):
        for size in ("1664x936", "1920x1080", "2560x1440", "3840x2160"):
            ctx = None, self.base, {"LARP_SCALING_MODE": "1/1", "LARP_MOTION_BLUR": "on"}, None
            with self.subTest(size=size), patch.object(puffin, "runtime", return_value=ctx), \
                    patch.object(sys, "argv", ["puffin.py", "play", "--resolution", size]), \
                    patch.object(sys, "stdout", new_callable=io.StringIO) as output, \
                    patch.object(puffin, "run_windows") as run:
                puffin.main()
                env = run.call_args.args[0][2]
                self.assertEqual(env["LARP_SCALING_MODE"], "2/3")
                self.assertEqual(env["LARP_RESOLUTION"], size)
                self.assertEqual(env["LARP_MOTION_BLUR"], "on")
                self.assertNotIn("LARP_TEXTURE_DETAIL", env)
                self.assertIn(f"resolution={size} scaling-mode=2/3", output.getvalue())

    def test_no_graphics_flags_keep_shell_comparison_settings(self):
        shell = {"LARP_SCALING_MODE": "2/3", "LARP_PERF_OVERLAY": "mini", "LARP_TEXTURE_DETAIL": "1"}
        ctx = None, self.base, shell.copy(), None
        with patch.object(puffin, "runtime", return_value=ctx), patch.object(sys, "argv", ["puffin.py", "play"]), \
                patch.object(sys, "stdout", new_callable=io.StringIO) as output, \
                patch.object(puffin, "run_windows") as run:
            puffin.main()
            self.assertEqual(run.call_args.args[0][2], shell)
            self.assertNotIn("Mac graphics", output.getvalue())

    def test_unsupported_graphics_rejected_before_runtime(self):
        for args in (["play", "--resolution", "1920x1080", "--scaling-mode", "1/1"],
                     ["play", "--resolution", "3440x1440"], ["prepare", "--scaling-mode", "3/4"],
                     ["play", "--frame-rate", "0"], ["play", "--texture-detail", "3"],
                     ["prepare", "--display-mode", "exclusive"], ["play", "--despeckle", "2"],
                     ["prepare-pipelines", "--motion-blur", "0"], ["play", "--depth-of-field", "1"],
                     ["play", "--perf-overlay", "mini"], ["inspect", "--resolution", "1280x720"],
                     ["check", "--frame-rate", "30"], ["bind", "--perf-overlay", "0"],
                     ["play", "--upscaler", "fsr"], ["play", "--frame-generation", "on"],
                     ["play", "--frame-generation", "2x"],
                     ["play", "--upscaler", "metalfx", "--frame-generation", "2x", "--metal-mode", "3"],
                     ["play", "--upscaler", "metalfx", "--resolution", "2560x1440"],
                     ["play", "--upscaler", "metalfx", "--resolution", "1280x720", "--scaling-mode", "1/1"],
                     ["play", "--upscaler", "metalfx", "--scaling-mode", "1/1"],
                     ["prepare", "--upscaler", "metalfx", "--backend", "mullion"],
                     ["play", "--metal-mode", "5"], ["inspect", "--metal-mode", "4"]):
            with self.subTest(args=args), patch.object(sys, "argv", ["puffin.py", *args]), \
                    patch.object(puffin, "runtime") as runtime, patch.object(sys, "stderr", new_callable=io.StringIO):
                with self.assertRaises(SystemExit):
                    puffin.main()
                runtime.assert_not_called()

    def test_metal_cache_fallback_only_points_at_existing_dxil(self):
        mode3 = puffin.cache_folder(self.base, "test", "0") / "shaders"
        mode4 = puffin.cache_folder(self.base, "test", "1") / "shaders"
        mullion = puffin.cache_folder(self.base, "test", "1", "mullion")
        self.assertNotIn(mullion, (mode3.parent, mode4.parent))
        mode3.mkdir(parents=True)
        self.assertFalse(puffin.alternate_shaders(self.base, "test", "0", "d3dmetal"))
        self.assertFalse(puffin.alternate_shaders(self.base, "old", "1", "d3dmetal"))
        for backend in ("d3dmetal", "mullion"):
            self.assertEqual(puffin.alternate_shaders(self.base, "test", "1", backend),
                             {"LARP_MACOS_DXIL_FALLBACK": puffin.windows(mode3)})
        self.assertFalse(mode4.exists())
        mode4.mkdir(parents=True)
        self.assertEqual(puffin.alternate_shaders(self.base, "test", "0", "d3dmetal"),
                         {"LARP_MACOS_DXIL_FALLBACK": puffin.windows(mode4)})

    def test_metalfx_selects_metal_mode_before_cache_and_lighting_setup(self):
        for mode, generation, output in (("0", "off", None), ("1", "2x", None),
                                         ("0", "off", "1280x720"), ("1", "2x", "1280x720")):
            flags = ["--metal-mode", "3"] if mode == "0" else ["--frame-generation", generation]
            if output:
                flags += ["--resolution", output]
            for action in ("play", "prepare", "prepare-pipelines"):
                ctx = None, self.base, {}, None
                with patch.object(sys, "argv", ["runner", action, "--upscaler", "metalfx", *flags]), \
                        patch.object(puffin, "runtime", return_value=ctx) as runtime, \
                        patch.object(puffin, "metalfx_features", return_value=(True, True)), \
                        patch.object(puffin, "run_windows") as run, patch.object(sys, "stdout", io.StringIO()):
                    puffin.main()
                    runtime.assert_called_once_with(False, mode=mode, backend="d3dmetal")
                    env = run.call_args.args[0][2]
                    self.assertEqual(env["LARP_UPSCALER"], "dlss")
                    self.assertEqual(env["LARP_SCALING_MODE"], "2/3")
                    self.assertEqual(env["LARP_RESOLUTION"], output or "1920x1080")
                    self.assertEqual(env["LARP_MACOS_METALFX"], "1")
                    self.assertEqual(env["D3DM_ENABLE_METALFX"], "1")
                    self.assertEqual(env["LARP_HDR"], "off")
                    self.assertEqual(env["LARP_FRAME_GENERATION"], generation)

    def test_metalfx_isolates_wine_aliases_and_checks_real_present(self):
        env = dict(D3DMETAL_RUNTIME_DIR=str(self.base), WINEDLLPATH="wine", WINEDLLOVERRIDES="orig")
        self.assertEqual(puffin.metalfx_features(env), (False, False))
        for group, name, path in puffin.bridge_files(env):
            path.parent.mkdir(parents=True)
            path.touch()
        with patch.object(subprocess, "check_output", return_value=b"1 0"):
            self.assertEqual(puffin.metalfx_features(env), (True, False))
            with self.assertRaisesRegex(ValueError, "unavailable"):
                puffin.apply_graphics(dict(env), {}, "metalfx", "2x")
        with puffin.metalfx_bridge((None, self.base, env, None)) as ctx:
            staged = ctx[2]
            temp = Path(staged["WINEDLLPATH"].split(":")[0])
            self.assertEqual(staged["WINEDLLOVERRIDES"], "nvngx=b;orig")
            self.assertEqual(staged["LARP_MNK_BINDINGS"], puffin.windows(self.base / "bin/bindings.ini"))
            for group, name, path in puffin.bridge_files(env):
                self.assertEqual((temp / group / name).resolve(), path)
        self.assertFalse(temp.exists())
        self.assertEqual(env["WINEDLLPATH"], "wine")
        path = self.base / "sample.log"
        for messages, result in [
            ("interpolator created", "METALFX_UPSCALE_FAILED"),
            ("upscale: first frame evaluated", "METALFX_FG_FAILED"),
            ("upscale: first frame evaluated\nMetalFX generated frame presented", None),
            ("upscale: first frame evaluated\nMetalFX generated frame presented\n"
             "MetalFX frame generation is off for the rest of the run", "METALFX_FG_FAILED")
        ]:
            path.write_text("MetalFX " + messages)
            self.assertEqual(puffin.metalfx_status(path, "2x"), result)

    def test_history_options_reject_unrelated_commands_and_invalid_ranges(self):
        for args in (["play", "--pipeline-prefix", "1", "0", "1"], ["prepare", "--limit", "2"],
                     ["prepare-pipelines", "--limit", "8193"], ["play", "--prediction-splits", "1:2:3"],
                     ["test", "--prediction-splits", "1:2"]):
            with patch.object(sys, "argv", ["puffin.py", *args]), patch.object(sys, "stderr", new_callable=io.StringIO):
                with self.assertRaises(SystemExit):
                    puffin.main()

    def test_only_play_uses_graphics_budgets(self):
        state = self.base/"state"
        state.mkdir()
        ctx = (None, state, {}, None)
        with patch.object(puffin, "runtime", return_value=ctx), \
                patch.object(puffin, "launch_windows") as launch, \
                patch.object(puffin, "check_lighting") as probe:
            for action in ("inspect", "prepare", "bind", "play"):
                with patch.object(sys, "argv", ["puffin.py", action]):
                    puffin.main()
                args = launch.call_args.args[2:]
                if action == "play":
                    probe.assert_called_once_with(ctx)
                    self.assertIn("--execute", args)
                    self.assertEqual(args[args.index("--card-budget") + 1], "7168")
                    self.assertEqual(args[args.index("--stream-budget") + 1], "2304")
                else:
                    probe.assert_not_called()
                    self.assertFalse({"--execute", "--card-budget", "--stream-budget"}.intersection(args))

    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.base = Path(work.name).resolve()
        self.root = self.base / "source tree"
        self.root.mkdir()
        (self.root / ".larp-root").touch()
        self.exe = self.base / "Games/Test game/game" / puffin.TITLE
        self.exe.parent.mkdir(parents=True)
        self.exe.write_bytes(b"stand-in")
        context = patch.multiple(puffin, ROOT=self.root, CALLER=self.base,
                                 HOME=self.base/"state", GAME_HASH=hashlib.sha256(b"stand-in").hexdigest())
        context.start()
        self.addCleanup(context.stop)

    def test_one_runtime_per_profile(self):
        with puffin.exclusive_profile(self.base):
            with self.assertRaisesRegex(ValueError, "Another Puffin"):
                with puffin.exclusive_profile(self.base):
                    self.fail("lock allowed a second session")
        with puffin.exclusive_profile(self.base):
            pass
        for name in ("puffin.exe", puffin.LAZY_EXE):
            with patch.object(subprocess, "check_output", return_value=str(self.base / "bin" / name)):
                with self.assertRaisesRegex(ValueError, "already running"):
                    with puffin.exclusive_profile(self.base):
                        self.fail("lock allowed a second process")

    def test_lazy_driver_cache_is_separate_only_for_lazy_play(self):
        lazy = {"LARP_LAZY_PIPELINES": "1"}
        cli = Path("puffin.exe")
        with patch.dict(puffin.os.environ, {}, clear=True):
            self.assertEqual(puffin.staged_name(cli, True, lazy), puffin.LAZY_EXE)
            self.assertEqual(puffin.staged_name(cli, False, lazy), cli.name)
            self.assertEqual(puffin.staged_name(cli, True, {"LARP_LAZY_PIPELINES": "0"}), cli.name)
            self.assertEqual(puffin.staged_name(Path("probe.exe"), True, lazy), "probe.exe")
            with patch.dict(puffin.os.environ, PUFFIN_LAZY_CACHE="0"):
                self.assertEqual(puffin.staged_name(cli, True, lazy), cli.name)

    def test_input_script_requires_reference_save_and_explicit_path(self):
        script = self.base/"pad steps"
        script.write_text("drive+1s trigger r 1")
        argv = ["puffin.py", "play", "--input-script", str(script)]
        with patch.object(sys, "argv", argv), patch.object(sys, "stderr", new_callable=io.StringIO):
            with self.assertRaises(SystemExit):
                puffin.main()
        ctx = (None, self.base, {}, None)
        with patch.object(sys, "argv", argv + ["--reference-save", "drive"]), \
                patch.object(puffin, "runtime", return_value=ctx), patch.object(puffin, "run_windows") as run:
            puffin.main()
            self.assertEqual(run.call_args.kwargs["reference"], "drive")
            self.assertEqual(ctx[2]["LARP_INPUT_SCRIPT"], puffin.windows(script))

    def test_failure_summary_omits_private_title_data(self):
        log = self.base / "test.log"
        log.write_bytes(b"title data including a private URL and invalid UTF-8 \xff\n")
        self.assertEqual(puffin.failure_details(log), "")
        with log.open("ab") as out:
            out.write(b"larp: unhandled exception 0xc0000005 at 0x1e8 [ERROR] "
                      b"XPC_ERROR_CONNECTION_INTERRUPTED XPC_ERROR_CONNECTION_INTERRUPTED\n"
                      b"Total mesh size (33792) exceeds the maximum mesh size allowed\n"
                      b"[ERROR] XPC_ERROR_CONNECTION_INTERRUPTED\n")
        self.assertEqual(puffin.failure_details(log),
                         "Unhandled exception 0xc0000005. Logged 2 Metal compiler connection errors. "
                         "Logged 1 oversized mesh error.")

    def test_selection_and_translation(self):
        for path in (None, "Games/Test game", "Games/Test game/game", str(self.exe)):
            self.assertEqual(puffin.title(path), self.exe)
        self.assertEqual(puffin.windows(Path("/a b/c")), "Z:\\a b\\c")
        for path in ("relative", "/bad:drive", "/two\\levels"):
            with self.assertRaises(ValueError):
                puffin.windows(Path(path))

    def test_reject_ambiguous_or_unknown_inputs(self):
        other = self.base / "Games/Other" / puffin.TITLE
        other.parent.mkdir()
        other.write_bytes(b"wrong")
        with self.assertRaisesRegex(ValueError, "Specify one"):
            puffin.title(None)
        with self.assertRaisesRegex(ValueError, "Unsupported"):
            puffin.title(str(other))

    def test_invalid_profile_never_creates_files_in_the_title(self):
        alias = self.base / "alias"
        alias.symlink_to(self.exe.parent)
        for action in ("play", "bind", "prepare", "prepare-pipelines", "launcher-info", "check"):
            with self.subTest(action=action), patch.object(puffin, "HOME", alias / "state"), \
                    patch.object(sys, "argv", ["puffin.py", action]), patch.object(puffin, "runtime") as runtime:
                with self.assertRaisesRegex(ValueError, "outside the game directory"):
                    puffin.main()
                runtime.assert_not_called()
                self.assertFalse((self.exe.parent / "state").exists())

    def test_reject_source_tree_symlink_and_state_in_game(self):
        link = self.base / "alias"
        link.symlink_to(self.root)
        with self.assertRaises(ValueError):
            puffin.outside_source((link/"output").resolve())
        with patch.object(puffin, "HOME", self.exe.parent / "state"):
            with self.assertRaises(ValueError):
                puffin.title(None)

    @unittest.skipUnless(sys.platform == "darwin", "macOS sandbox")
    def test_offline_and_read_only(self):
        # Loopback only. No external connections or real files are involved.
        script = """
import errno, socket, sys
from pathlib import Path
for path in sys.argv[1:]:
    try:
        Path(path).write_bytes(b"fail")
    except PermissionError:
        pass
    else:
        raise AssertionError(path)
for kind in [socket.SOCK_STREAM, socket.SOCK_DGRAM]:
    with socket.socket(socket.AF_INET, kind) as sock:
        assert sock.connect_ex(("127.0.0.1", 1)) in (errno.EPERM, errno.EACCES)
Path("logs").write_text("ok")
"""
        subprocess.run(["/usr/bin/sandbox-exec", "-D", f"SOURCE={self.root}", "-D",
                        f"PACKAGE={self.exe.parent}", "-p", puffin.PRIVATE, sys.executable,
                        "-B", "-c", script, self.root/"test", self.exe], check=True, cwd=self.base)
        self.assertEqual(self.exe.read_bytes(), b"stand-in")
        self.assertEqual((self.base/"logs").read_text(), "ok")


if __name__ == "__main__":
    unittest.main()
