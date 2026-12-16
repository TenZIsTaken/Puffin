"""Synthetic runtime transaction and route-integrity checks. No gameplay evidence."""

from datetime import datetime, timedelta, timezone
import json
from pathlib import Path, PureWindowsPath
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_runtime_report as rr
import translation_variants as v


def at(second):
    return datetime(2026, 1, 1, tzinfo=timezone.utc) + timedelta(seconds=second)


def t(second):
    return at(second).isoformat().replace("+00:00", "Z")


class PanWindows(unittest.TestCase):
    def test_late_start_distinct_clocks(self):
        lines = [f"{t(n*30)} input script: right stick anchor frame={99999+n} present={94000+n*1000}"
                 for n in range(6)]
        lines.insert(1, f"{t(.02)} capture window anchored to scripted pan metered=94000 queue=94011")
        env = dict(LARP_FULLSCREEN_AFTER="pan+120", LARP_COPY_REPLAY_AFTER="pan+300")
        self.assertEqual(rr.pan_windows(lines, env), (94131, 94311, at(30)))
        for bad in [lines[1:], lines[:1] + lines[2:], lines + [lines[1]],
                    [row.replace("metered=94000", "metered=95000") for row in lines]]:
            with self.assertRaises(ValueError):
                rr.pan_windows(bad, env)
        for value in ["pan+0", "pan+184", "pan+-30", "3530", "pan+18446744073709551600"]:
            with self.assertRaises(ValueError):
                rr.pan_windows(lines, dict(env, LARP_COPY_REPLAY_AFTER=value))


def save(path, obj):
    path.write_text(json.dumps(obj), encoding="utf-8")


def seal(root):
    save(root / "telemetry-sha256.json", dict(score=False, files={k: v.digest(root / k) for k in rr.SOURCES}))


def synthetic(root):
    digest = "a" * 64
    script = Path(rr.__file__).with_name("translation_waterfront.txt")
    (root / "input.txt").write_bytes(script.read_bytes())
    (root / "bindings.ini").write_bytes(b"fixture")
    (root / "pid").write_text("123")
    stage, local = PureWindowsPath("C:/lab/stage"), PureWindowsPath("C:/lab") / root.name
    cfg = dict(v.PROFILE, FRAME_PROGRAM="1", HEAP_PACKED="1", STAGING_REGIONS="1", STREAM_CLOSE="1",
               OBJECT_DELTAS="1", CARD_TIMES="lists", SUBMIT_TIMINGS="1", MEM_LOG="1", IDLE_READ_TRIM="1",
               GAME_DIR=r"C:\game")
    cfg.update({k: str(stage / path) for k, path in v.ASSETS.items()})
    cfg.update({k: str(local / path) for k, path in v.LOCAL.items()})
    save(root / "run.json", dict(kind="discovery", score=False, arm="runtime-diagnostic", build="unit",
        env={"LARP_" + k: value for k, value in cfg.items()}, script=v.digest(script),
        bindings=v.digest(root / "bindings.ini"), profile=digest, run=root.name, title=digest, exe_sha256=digest,
        command=[str(stage / "puffin.exe"), "run", r"C:\game\game_scarlett_master.exe",
                 "--execute", "--console", "series-x", "--", "-skipToIIS"],
        data={"settings.ini": digest, "saves/player": digest}, shaders={"test": digest},
        runtime={name: {"test": digest} for name in ("dlss", "streamline", "D3D12")}))
    save(root / "exit.json", dict(status=0, marks=6))
    save(root / "discovery.json", dict(score=False, start=t(25), stop=t(135), profile=digest,
        route_report_counts={"Object snapshot delta projections": 1, "send as prepared (": 1},
        mouse=dict(anchors=6, movements=0, capture_releases=0), grading=dict(twin=dict(exact=True)),
        telemetry={"host": {"samples": 110, "largest_gap_seconds": 1, "free_commit_mib": {"min": 4}},
                   "gpu": {"samples": 110, "largest_gap_seconds": 1}}))
    for k, values in (("monitor", [[[9, 0, 0, 3840, 2160, True]]]), ("guard", [123, [0, 0, 3840, 2160], [], digest])):
        (root / (k + ".jsonl")).write_text("\n".join(json.dumps([t(i), *values]) for i in range(24, 137)))
    rows = [
        f"{t(1)} puffin: puffin build PUFFIN-BUILD-ID:unit;",
        f"{t(2)} frame program selection mask=15",
        f"{t(2)} NVIDIA sun-tile guard active: using unpromoted bindings",
        f"{t(7)} input script: frame 700, 7.0 s: press A 350 ms",
        f"{t(15)} input script: frame 810, 15.0 s: stick l 0 0",
        f"{t(20)} input script: frame 860, 20.0 s: stick l 0 0",
        f"{t(45)} send as prepared (test) order_violations=0 sent_with_unsent_dependency=0",
        f"{t(45)} Object snapshot delta projections consistent=true",
    ]
    for second, x in zip((25, 55, 65, 95, 105, 135), ("0.58", "0", "-0.58", "0", "0.68", "0")):
        frame = 660 + 10 * second
        ids = f"frame={frame} present={frame-1}"
        rows += [
            f"{t(second)} input script: mouse activity {ids} movements=1 releases=1 dedicated_capture=true",
            f"{t(second)} input script: right stick anchor {ids}",
            f"{t(second)} input script: frame {frame}, {second}.0 s: stick r {x} 0",
        ]
    for sec in range(23, 139, 5):
        rows += [
            f"{t(sec)} present interval sequence end={659+10*sec} dropped=0 indirect=0 us={[100000]*50}",
            f"{t(sec)} frame budget frames=50 draws=1 dropped=0",
            f"{t(sec)} {rr.DEPS} hits=22 compiled=4 rejected=3 cold=8 covered=176 refreshes=2 "
            "declarations=5 planned=6 inputs=220 prior_frame=11 stale=1",
            f"{t(sec)} {rr.CLOSE} frames=50 requested=false titles=10 appended=9 pooled=0 batches=0 "
            "inline_us=234 pool_us=0 late_heap_pairs=0",
            f"{t(sec)} {rr.STREAM} frames=50 worker=4 declined=3 reclaimed=1 worker_us=500 wait_us=17 synchronous_us=50",
            f"{t(sec)} {rr.CARD}, per frame over 50 frames: graphics queue",
            f"{t(sec)} {rr.BIND} selected=20.0 prior=16.0 fallback=1 words=10.0 patches=1.0 "
            f"bindings=8 setters=5000 live_bytes=100 peak_bytes=120 compiled_total={sec}",
            f"{t(sec)} {rr.DENSE} built=4 eligible_prior=1 entries=9",
        ]
    for sec in range(18, 144, 12):
        rows.append(f"{t(sec + .1)} {rr.THIN} runs=5 setters=500 planned=400 fused=330 misses=5 compiled=0")
    for sec in range(23, 139):
        rows += [
            f"{t(sec)} {rr.REGIONS} frames=10 cuts=18 bytes=400 installed=2 fallback=2 fallback_bytes=50 "
            "backings=2 busy_bytes=262144",
            f"{t(sec)} {rr.PACKED}, per frame small_blocks=1.3 coalesce=true dense_batch=true packed_saved_cuts=2.4",
        ]
    for sec in range(23, 135, 10):
        rows += [
            f"{t(sec)} {rr.TRIM} ticks={sec} trimmed_bytes={sec*1000} protected_classes=1",
            f"{t(sec)} {rr.CACHE} containers=1 source_mb=200 translations=1 translated_mb=10 "
            f"idle_reads_mb=63 hits={sec*2} misses={sec} released_reads_mb={sec}",
        ]
    text = "\n".join(sorted(rows, key=lambda s: (v.stamp(s.split()[0]), rr.REGIONS not in s and rr.PACKED not in s)))
    (root / "launcher.log").write_text(text, encoding="utf-8")
    seal(root)
    return text


class Discovery(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.text = synthetic(self.root)

    def test_full_only_independent_clocks_and_units(self):
        result = rr.analyze(self.root, True)
        self.assertIs(result["score"], False)
        self.assertEqual(result["route"]["present_intervals"], 1100)
        self.assertEqual(result["pressure"]["host"]["free_commit_mib"]["min"], 4)
        card = result["card"]
        self.assertEqual(card["frames"], 1050)
        self.assertEqual(card["compiled_in_full_windows"], 105)
        self.assertEqual(card["gauges"]["peak_bytes"]["max"], 120)
        self.assertEqual(card["per_frame"]["setters"], 5000)
        self.assertEqual(card["fractions"]["eligible_prior_of_built"], .25)
        self.assertEqual(len(card["excluded_partial_windows"]), 2)
        self.assertEqual((card["uncovered_start_s"], card["uncovered_end_s"]), (3, 2))
        thin = result["deferred_setters"]
        self.assertEqual((thin["frames"], thin["totals"]["setters"]), (960, 4000))
        self.assertEqual(thin["fractions"]["planned_of_setters"], .8)
        submit = result["submission"]
        self.assertEqual(submit["fractions"]["worker_of_streamed"], .5)
        self.assertEqual(submit["fractions"]["covered_of_inputs"], .8)
        self.assertEqual(submit["totals"]["stale"], 21)
        self.assertEqual(submit["per_frame"]["inline_us"], 234/50)
        self.assertEqual(submit["per_frame"]["wait_us"], 17/50)
        stage = result["staging"]
        self.assertEqual(stage["max_observed_backing_bytes"], 32 << 20)
        self.assertEqual(stage["fractions"]["shared_of_eligible_cuts"], .9)
        self.assertEqual(stage["per_frame"]["packed_saved_cuts"], 2.4)
        self.assertEqual(len(stage["windows"]), 110)
        idle = result["idle_reads"]
        self.assertEqual(idle["delta"]["trimmed_bytes"], 100000)
        self.assertEqual(idle["delta"]["released_reads_mb"], 100)
        self.assertEqual(idle["hit_fraction"], 2/3)
        self.assertEqual(idle["uncovered_end_s"], 2)

    def test_reject_invalid_before_parsing(self):
        (self.root / "INVALID.txt").write_text("interrupted")
        (self.root / "discovery.json").unlink()
        with self.assertRaisesRegex(ValueError, "invalidated"):
            rr.analyze(self.root)

    def test_projection_uses_interval_denominator_and_requires_consistent_settings(self):
        rows = []
        for line in self.text.splitlines():
            rows.append(line)
            if rr.STREAM in line:
                rows.append(f"{line.split()[0]} {rr.PROJECTION} stages=14.00 fallback=6.00 failed=0.00 "
                            "rows=100.00 fed=25.00 staged=10.00 bundles=10.00 reused=2.00 "
                            "compiled_total=5 live_bytes=200 peak_bytes=400")
        path = self.root / "launcher.log"
        path.write_text("\n".join(rows))
        seal(self.root)
        with self.assertRaisesRegex(ValueError, "promoted SRV setting"):
            rr.analyze(self.root, True)
        meta = v.load(self.root / "run.json")
        meta["env"]["LARP_PROMOTED_PROGRAM"] = "1"
        save(self.root / "run.json", meta)
        seal(self.root)
        result = rr.analyze(self.root, True)
        values = result["promoted_srvs"]
        self.assertEqual(values["frames"], result["submission"]["frames"])
        self.assertEqual(values["fractions"], dict(attempted=.7, row_reuse=.35, bundle_reuse=.2))
        self.assertEqual(values["gauges"]["peak_bytes"]["max"], 400)
        rows.pop(next(i for i, row in enumerate(rows) if rr.PROJECTION in row))
        path.write_text("\n".join(rows))
        seal(self.root)
        with self.assertRaisesRegex(ValueError, "missing/duplicate"):
            rr.analyze(self.root)

    def test_invalid_still_fails_if_marker_removed(self):
        ledger = self.root / "telemetry-sha256.json"
        data = v.load(ledger)
        data["files"]["INVALID.txt"] = "a" * 64
        save(ledger, data)
        with self.assertRaisesRegex(ValueError, "invalidated"):
            rr.analyze(self.root)

    def test_whole_transactions_missing(self):
        for at_time, sources in [(t(40), (rr.REGIONS, rr.PACKED)), (t(54.1), (rr.THIN,)),
                                 (t(48), (rr.CARD, rr.BIND, rr.DENSE))]:
            with self.subTest(labels=sources):
                rows = [s for s in self.text.splitlines()
                        if not (s.startswith(at_time) and any(src in s for src in sources))]
                (self.root / "launcher.log").write_text("\n".join(rows))
                seal(self.root)
                with self.assertRaisesRegex(ValueError, "coverage mismatch|missing card"):
                    rr.analyze(self.root)

    def test_guard_or_inventory_failure(self):
        monitor = self.root / "monitor.jsonl"
        monitor.write_text(monitor.read_text().replace("true", "false"))
        with self.assertRaisesRegex(ValueError, "changed evidence"):
            rr.analyze(self.root)
        seal(self.root)
        with self.assertRaisesRegex(ValueError, "lost 4K"):
            rr.analyze(self.root)

    def test_reject_torn_evidence_and_failed_guards(self):
        for original, new in [
            ("order_violations=0", "order_violations=1"), ("mask=15", "mask=7"),
            (t(55) + " input script: mouse activity frame=1210 present=1209 movements=1",
             t(55) + " input script: mouse activity frame=1210 present=1209 movements=3"),
            ("end=1039 dropped=0", "end=1039 dropped=1"), ("frames=50 worker=4", "frames=49 worker=4"),
            ("packed_saved_cuts=2.4", "packed_saved_cuts=nan"), ("busy_bytes=262144", "busy_bytes=1"),
            ("stale=1", "stale=1 stale=1"), ("ticks=53", "ticks=1"),
            (rr.DEPS, "absent"), ("requested=false", "requested=true"), ("fused=330", "fused=450"),
        ]:
            with self.subTest(original=original):
                self.assertIn(original, self.text)
                (self.root / "launcher.log").write_text(self.text.replace(original, new, 1))
                seal(self.root)
                with self.assertRaises(ValueError):
                    rr.analyze(self.root)

    def test_weight_rates_only_by_their_own_frames(self):
        records = [rr.Sample(at(sec), at(sec), dict(frames=n, packed_saved_cuts=value, cuts=6))
                   for sec, n, value in [(20, 5, 100.0), (30, 5, 80.0), (40, 50, 3.0),
                                         (50, 100, 6.0), (60, 100, 0.0)]]
        result = rr.summary(records, at(25), at(55), False)
        self.assertEqual(result["per_frame"], dict(packed_saved_cuts=5, cuts=.08))
        self.assertEqual(result["totals"], dict(cuts=12))
        self.assertIsNone(rr.ratio(0, 0))


if __name__ == "__main__":
    unittest.main()
