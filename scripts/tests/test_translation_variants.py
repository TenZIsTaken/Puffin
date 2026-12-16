"""Synthetic input validation only. No fixtures here measure Puffin or native performance."""

from datetime import datetime, timedelta, timezone
from hashlib import sha256
from importlib.util import find_spec
import json
import os
from pathlib import Path, PureWindowsPath
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_variants as v
from translation_telemetry import GPU, EVENTS


PLAN = {"A": {}, "B": {"LARP_DENSE_USER_DATA": "1", "LARP_INDEXED_SRVS": "adaptive"}}
FIRST = datetime(2026, 1, 1, tzinfo=timezone.utc)
HASH = sha256(b"fixture").hexdigest()


def write(path, obj):
    path.write_text(json.dumps(obj), encoding="utf-8")


def profile(arm, name):
    env = {"LARP_" + k: val for k, val in v.PROFILE.items()}
    stage = PureWindowsPath("C:/lab") / arm
    local = PureWindowsPath("C:/lab/runs") / name
    for source, layout in [(stage, v.ASSETS), (local, v.LOCAL)]:
        env.update({"LARP_" + k: str(source / value) for k, value in layout.items()})
    env.update(LARP_CACHE_DIR=str(stage / "cache"), LARP_GAME_DIR=r"C:\title")
    return {**env, **PLAN[arm]}


def manifest(identity, rows):
    from blake3 import blake3
    body = b"VICMAN02" + identity * 32 + b"".join(k * 16 + b * 16 for k, b in rows)
    return body + blake3(body).digest()


def right_stick_steps(t):
    for at, x in zip((25, 55, 65, 95, 105, 135), ("0.58", "0", "-0.58", "0", "0.68", "0")):
        frame = 660 + 10 * at
        pair = f"frame={frame} present={frame-1}"
        yield f"{t(at)} input script: mouse activity {pair} movements=2 releases=1 dedicated_capture=true"
        yield f"{t(at)} input script: right stick anchor {pair}"
        yield f"{t(at)} input script: frame {frame}, {at}.0 s: stick r {x} 0"


def make_run(root, arm, number):
    root.mkdir()
    env = profile(arm, root.name)
    start = FIRST + timedelta(seconds=number * 200)

    def t(n):
        return (start + timedelta(seconds=n)).isoformat().replace("+00:00", "Z")

    script = (Path(__file__).resolve().parents[1] / "translation_waterfront.txt").read_bytes()
    (root / "input.txt").write_bytes(script)
    (root / "bindings.ini").write_bytes(b"test")
    meta = dict(kind="score", run=root.name, arm="stage-" + arm, env=env, exe_sha256=HASH, script=v.digest(root / "input.txt"),
                command=[rf"C:\lab\{arm}\puffin.exe", "run", r"C:\title\game_scarlett_master.exe",
                         "--execute", "--console", "series-x", "--", "-skipToIIS"],
                title=HASH, runtime={k: {"test": HASH} for k in ("dlss", "streamline", "D3D12")},
                shaders={"test": HASH}, data={"7952987A/settings.ini": HASH, "7952987A/saves/player": HASH}, utc=t(0))
    write(root / "run.json", meta)
    write(root / "exit.json", {"status": 0, "marks": 6})
    raw = manifest(arm.encode(), [(b"K", arm.encode())])
    info, _ = v.manifest(raw)
    state = dict(manifest=info, history={k: HASH for k in v.HISTORY + v.STORAGE},
                 shaders={"count": 7, "sha256": v.fingerprint(arm)}, blobs={"count": 2, "sha256": HASH})
    for phase, at in [("before", 1), ("after", 145)]:
        record = dict(version=1, arm=arm, phase=phase, utc=t(at), state=state, machine="unit",
                      run=v.digest(root / "run.json"), plan=v.fingerprint(PLAN),
                      cache=env["LARP_CACHE_DIR"], environment=HASH, extras=HASH)
        write(root / f"variant-{phase}.json", record)
        (root / f"variant-{phase}.bin").write_bytes(raw)

    (root / "pid").write_text("333")
    def log(name, row):
        (root / name).write_text("\n".join(json.dumps([t(i), *row]) for i in range(24, 137)))
    log("monitor.jsonl", [[[7, 0, 0, 3840, 2160, True]]])
    log("guard.jsonl", [333, [0, 0, 3840, 2160], [], HASH])
    host = ["utc,pid,private_mib,working_set_mib,available_ram_mib,free_commit_mib"]
    gpu = [", ".join(["timestamp", "name", "driver_version", *GPU, *("clocks_event_reasons." + k for k in EVENTS)])]
    for i in range(24, 136):
        host.append(f"{t(i)},333,5,5,5,5")
        timestamp = (start + timedelta(seconds=i)).strftime("%Y/%m/%d %H:%M:%S.%f")
        gpu.append(f"{timestamp}, NVIDIA test, 123, " + "20, " * len(GPU) + "Not Active, Not Active, Not Active")
    (root / "memory-123-333.csv").write_text("\n".join(host))
    (root / "gpu.csv").write_text("\n".join(gpu))

    cold = " ".join(k + "=0" for k in v.COLD)
    lines = [
        f'{t(2)} puffin: puffin build build="PUFFIN-BUILD-ID:fixture;"',
        f'{t(2)} dstorage store: read dir={env["LARP_CACHE_DIR"]}\\dstorage entries=3 bad_records=0 torn_index_bytes=0 unindexed_data_bytes=0',
        f"{t(2)} shader replacements: folder read usable=3 with_structure_views=0 with_interface=0 refused=0",
        f"{t(2)} host device: selected hardware adapter name=\"NVIDIA test\"",
        f"{t(2)} host device: wave lanes min=32 max=32",
        f"{t(2)} thread placement: test",
        "settings test options set: frame_rate=60 upscaler=dlss upscaler_mode=quality ray_reconstruction=on frame_generation=off reflex=boost",
        "settings the title's first settings apply: test",
        f'{t(3)} pipeline warm manifest: loaded, entries=1 file="current" mode=On ms=1',
        f"{t(3)} host pipeline workers: started workers=8",
        f"{t(3)} NVIDIA sun-tile guard active: using unpromoted bindings shaders=[compute 9991e29feaa26e3e]",
        f'{t(4)} startup cache reuse checkpoint="startup" shader_hits=3 loaded_with_blob=4 {cold}',
        f"{t(4)} startup queue drained made=3 manifest_skipped=1",
        f'{t(5)} render phases cache reuse checkpoint="render phases" shader_hits=3 loaded_with_blob=4 {cold}',
        f"{t(6)} DLSS: first frame evaluated input=1712x960 output=2560x1440",
        f'{t(6)} switched denoiser switches=1 to="Ray Reconstruction"',
        f"{t(7)} input script: frame 700, 7.0 s: press A 350 ms",
        f"{t(15)} input script: frame 810, 15.0 s: stick l 0 0",
        f"{t(20)} input script: frame 860, 20.0 s: stick l 0 0",
    ]
    lines.extend(right_stick_steps(t))
    for at in range(23, 140, 5):
        lines.extend((
            f"{t(at)} times between presents over 50 frames: 99th 55.0, total interval 5000000 us",
            f"{t(at)} frame budget frames=50 draws=300000 dropped=0 prep_us=50000 present_us=0 "
            "thin_wait_us=0 thin_inline_us=0 thin_sleep_us=0 pso_wait_us=0 gpu_wait_us=0",
            f"{t(at)} (1 ms preparing: ...), 6000 draws/frame; dropped per frame: 0 without a host pipeline",
            f"{t(at)} send as prepared (test) order_violations=0 sent_with_unsent_dependency=0",
        ))
    lines.append(f"{t(136)} present interval sequence end=2009 dropped=0 indirect=0 us={[100000]*1100}")
    (root / "launcher.log").write_text("\n".join(lines), encoding="utf-8")


class PlanTests(unittest.TestCase):
    def test_hot_switch_and_page_filters_are_explicit(self):
        for candidate in [{}, {"LARP_DENSE_USER_DATA": "1"},
                          {"LARP_DENSE_USER_DATA": "1", "LARP_INDEXED_SRVS": "1"}]:
            with self.assertRaises(ValueError):
                v.validate_plan({"A": {}, "B": dict(candidate, LARP_HOT_TABLES="loops")})
        v.validate_plan({"A": {}, "B": dict(PLAN["B"], LARP_HOT_TABLES="loops")})
        pair = "a" * 16 + "+" + "b" * 16
        self.assertEqual(v.draw_records("pages:" + pair), ("pages", frozenset([pair])))
        for invalid in ["pages", "pages:1", "pages:" + "a"*16, "pages:" + pair + "," + pair]:
            self.assertRaises(ValueError, v.draw_records, invalid)

    def test_route_mouse_activity_requires_ordered_complete_capture_and_no_new_movement(self):
        rows = list(right_stick_steps(lambda n: (FIRST + timedelta(seconds=n)).isoformat()))
        self.assertEqual(v.check_mouse_activity(rows), dict(anchors=6, movements=0, capture_releases=0))
        for broken in ([], rows[1:], rows + rows[:1], rows[:3] + rows[4:6] + rows[3:4] + rows[6:],
                       rows[:3] + rows[:3] + rows[6:]):
            with self.assertRaises(ValueError):
                v.check_mouse_activity(broken)
        for before, after in [
            ("frame=1210", "frame=1209"), ("present=1209", "present=1210"),
            ("00:00:55", "00:00:53"), ("00:00:55", "00:00:56"),
            ("dedicated_capture=true", "dedicated_capture=false"), ("releases=1", "releases=2"),
            ("movements=2", "movements=3"), ("movements=2", "movements=0"),
            ("movements=2", "movements=-1"), ("movements=2", f"movements={2**64}"),
        ]:
            changed = rows.copy()
            changed[3] = changed[3].replace(before, after)
            with self.subTest(field=before, value=after), self.assertRaises(ValueError):
                v.check_mouse_activity(changed)

    def test_exact_arms_and_no_unknown_observers(self):
        for arm in "AB":
            meta = dict(kind="score", env=profile(arm, "run"))
            self.assertEqual(v.identify(meta, PLAN), arm)
            for key in ["LARP_INDEXED_SRVS", "LARP_NEW_PROBE", "LARP_MEM_LOG", "LARP_HEAP_SHORT_GAPS", "LARP_RT"]:
                bad = dict(meta, env={**meta["env"], key: "off"})
                with self.assertRaises(ValueError):
                    v.identify(bad, PLAN)
            with self.assertRaises(ValueError):
                v.identify(dict(meta, kind="capture"), PLAN)

    def test_report_modes_missing_dense_and_duplicates(self):
        for invalid in ({}, {"LARP_MESH_SCHEDULE": "report"}, {"LARP_MESH_EARLY_COUNTS": "report"},
                        {"LARP_INDEXED_SRVS": "adaptive"}, {"LARP_PACKED_RECORDS": "report"},
                        {"LARP_MESH_SHARED_PREFIX": "report"}, {"LARP_TABLE_FORWARD": "report"},
                        {"LARP_PREFIX_TIMES": "1"}, {"LARP_STREAM_UNIFIED": "1"}, {"LARP_PROMOTED_PROGRAM": "1"},
                        {"LARP_BOUNDED_STRIDE_LOADS": "0"}, {"LARP_IDLE_READ_TRIM": "1"},
                        {"LARP_DENSE_USER_DATA": "0"}, {"LARP_GPU_TIMING": "1"}):
            with self.assertRaises(ValueError):
                v.validate_plan({"A": {}, "B": invalid})
        with self.assertRaises(ValueError):
            json.loads('{"A":{},"A":{}}', object_pairs_hook=v.unique)
        v.validate_plan({"A": PLAN["B"], "B": {**PLAN["B"], "LARP_MESH_FINAL_INDICES": "1"}})
        v.validate_plan({"A": {}, "B": {"LARP_MESH_EARLY_COUNTS": "1"}})
        v.validate_plan({"A": {}, "B": {"LARP_PACKED_RECORDS": "1", "LARP_BOUNDED_STRIDE_LOADS": "1"}})
        v.validate_plan({"A": {}, "B": {"LARP_TABLE_FORWARD": "1", "LARP_MESH_SHARED_PREFIX": "1"}})

    def test_bounded_compiler_options_require_exact_modes(self):
        switches = {k: "1" for k in ("LARP_CUBE_DIRECTION", "LARP_MESH_PREDICATE",
                                    "LARP_RECORD_ADDRESS", "LARP_WAVE_SELECTOR", "LARP_SCALAR_SELECTOR")}
        v.validate_plan({"A": {}, "B": switches})
        v.validate_plan({"A": {}, "B": dict(switches, LARP_SCALAR_SELECTOR="routes")})
        for key in switches:
            for value in ("0", "report", "true", "routes "):
                with self.assertRaises(ValueError):
                    v.validate_plan({"A": {}, "B": {key: value}})


@unittest.skipUnless(find_spec("blake3"), "VICMAN02 fixtures require blake3")
class EvidenceTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.runs = [Path(temp.name) / f"test-{n}" for n in range(4)]
        for n, (root, arm) in enumerate(zip(self.runs, "ABBA")):
            make_run(root, arm, n)
        self.first = self.runs[0]

    def test_complete_blocks_and_reuse(self):
        report = v.compare(self.runs, 0, PLAN)
        self.assertEqual(report["changed_graphics_mappings"], 1)
        self.assertEqual(report["runs"][0]["mouse"], dict(anchors=6, movements=0, capture_releases=0))
        for paths in (self.runs[:2], self.runs[::-1], self.runs + self.runs):
            with self.assertRaises(ValueError):
                v.compare(paths, 0, PLAN)

    def test_score_excludes_real_motion_or_a_missing_mouse_guard(self):
        path = self.first / "launcher.log"
        original = path.read_text()
        for broken in (original.replace("input script: mouse activity", "absent"),
                       original.replace("present=2009 movements=2", "present=2009 movements=3")):
            path.write_text(broken)
            with self.assertRaisesRegex(ValueError, "mouse"):
                v.compare(self.runs, 0, PLAN)

    def test_only_exact_guarded_score_logs(self):
        path = self.first / "launcher.log"
        original = path.read_text()
        for before, after in [
            ("sun-tile guard active", "unknown"), ("shader_misses=0", "shader_misses=1"),
            ("loaded_with_blob=4", "loaded_with_blob=0"), ('file="current"', 'file="none"'),
            ("mode=On", "mode=Verify"), ("order_violations=0", "order_violations=1"),
            ("dropped=0", "dropped=1"), ("input=1712x960", "input=1600x900"),
            ("stick l 0 0", "stick l 0 0.1"), ("draws=300000", "draws=500000"),
            ("Ray Reconstruction", "DLSS SR"), ("sent_with_unsent_dependency=0", "guard_missing"),
            ("upscaler_mode=quality", "upscaler_mode=performance"),
        ]:
            with self.subTest(field=before):
                path.write_text(original.replace(before, after))
                with self.assertRaises(ValueError):
                    v.compare(self.runs, 0, PLAN)

    def test_reject_probe_stale_monitor_lost_focus_and_missing_receipts(self):
        for marker in ("gpm.csv", "INVALID.txt", "commit-1.json", "images"):
            p = self.first / marker
            p.touch()
            with self.assertRaises(ValueError):
                v.audit(self.first, 0, PLAN)
            p.unlink()
        monitor = self.first / "monitor.jsonl"
        original = monitor.read_text()
        for second, foreground in [(26, True), (2, False)]:
            write(monitor, [(FIRST + timedelta(seconds=second)).isoformat(), [[5, 0, 0, 3840, 2160, foreground]]])
            with self.assertRaises(ValueError):
                v.audit(self.first, 0, PLAN)
        monitor.write_text(original)
        (self.first / "variant-before.json").unlink()
        with self.assertRaises(ValueError):
            v.compare(self.runs, 0, PLAN)

    def test_reject_prestate_drift_or_rewritten_catalog(self):
        path = self.first / "variant-before.json"
        original = path.read_text()
        for section in ("history", "shaders", "blobs", "manifest"):
            item = json.loads(original)
            key = "drawn-pipelines.txt" if section == "history" else "sha256"
            item["state"][section][key] = "d" * 64
            write(path, item)
            with self.assertRaises(ValueError):
                v.compare(self.runs, 0, PLAN)

    def test_operator_guard_rejects_incomplete_geometry_and_concurrent_work(self):
        file = self.first / "guard.jsonl"
        original = file.read_text().splitlines()
        for rows in (original[:50] + original[53:], original[:90], [], original[::-1]):
            file.write_text("\n".join(rows))
            with self.assertRaises(ValueError):
                v.audit(self.first, 0, PLAN)
        for field, value in [(1, 432), (2, [0, 0, 2560, 1440]), (3, ["cargo.exe"]), (4, "0"*64)]:
            row = json.loads(original[50])
            row[field] = value
            file.write_text("\n".join(original[:50] + [json.dumps(row)] + original[51:]))
            with self.assertRaises(ValueError):
                v.audit(self.first, 0, PLAN)

    def test_reject_cross_arm_aliases_and_changed_work(self):
        original = v.audit
        for kind in ("cache", "manifest", "shaders", "work", "code"):
            states = {}

            def altered(root, offset, plan):
                key, state, run, records = original(root, offset, plan)
                if run["arm"] == "A":
                    states["A"] = state
                elif kind == "manifest":
                    state["manifest"]["identity"] = states["A"]["manifest"]["identity"]
                elif kind in ("cache", "shaders"):
                    state[kind] = states["A"][kind]
                elif kind == "work":
                    records = {b"M"*16: b"B"*16}
                elif kind == "code":
                    records = {b"K"*16: b"A"*16}
                return key, state, run, records

            with self.subTest(kind=kind), patch.object(v, "audit", altered), self.assertRaises(ValueError):
                v.compare(self.runs, 0, PLAN)

    def test_manifest_order_digest_and_truncation(self):
        raw = (self.first / "variant-before.bin").read_bytes()
        for data in (raw[:40], raw[:-1], raw[:-1] + bytes([raw[-1] ^ 1]), manifest(b"A", []),
                     manifest(b"A", [(b"B", b"K"), (b"A", b"M")]),
                     manifest(b"A", [(b"B", b"K"), (b"B", b"M")])):
            with self.assertRaises(ValueError):
                v.manifest(data)

    def test_cache_snapshot_requires_one_identity_and_real_blobs(self):
        cache = self.first / "cache"
        pipelines = cache / "pipelines"
        blobs = pipelines / "blobs"
        for directory in (cache / "dstorage", blobs / "41", cache / "shaders" / "ff"):
            directory.mkdir(parents=True)
        for file in v.HISTORY:
            (pipelines / file).write_bytes(b"title")
        for file in v.STORAGE:
            (cache / "dstorage" / file).write_bytes(b"storage")
        (cache / "shaders" / "ff" / ("a" * 62)).write_bytes(b"x" * 80)
        file = blobs / ("warm-manifest-v2-" + "41"*32 + ".bin")
        file.write_bytes(manifest(b"A", [(b"K", b"A")]))
        (blobs / "41" / ("42"*15)).write_bytes(b"x" * 80)
        with self.assertRaisesRegex(ValueError, "missing referenced"):
            v.cache_state(cache)
        (blobs / "41" / ("41"*15)).write_bytes(b"x" * 80)
        self.assertEqual(v.cache_state(cache)[0]["manifest"]["entries"], 1)
        (blobs / "warm-manifest-v2-extra.bin").write_bytes(file.read_bytes())
        with self.assertRaisesRegex(ValueError, "exactly one"):
            v.cache_state(cache)

    @unittest.skipUnless(os.name == "nt", "snapshot runner uses absolute Windows paths")
    def test_snapshot_commands_capture_child_environment_and_bracket_pid(self):
        stage = self.first.resolve() / "stage"
        root = self.first.resolve() / "launch"
        root.mkdir()
        stage.mkdir()
        (stage / "puffin.exe").write_bytes(b"fixture")
        (root / "input.txt").write_bytes(b"test")
        meta = v.load(self.first / "run.json")
        meta.update(run=root.name, script=v.digest(root / "input.txt"), utc="2000-01-01T00:00:00Z")
        meta["command"][0] = str(stage / "puffin.exe")
        for source, layout in [(stage, v.ASSETS), (root, v.LOCAL)]:
            meta["env"].update({"LARP_" + k: str(source / name) for k, name in layout.items()})
        cache = stage / "cache"
        cache.mkdir()
        meta["env"]["LARP_CACHE_DIR"] = str(cache)
        write(root / "run.json", meta)
        state = v.load(self.first / "variant-before.json")["state"]
        raw = (self.first / "variant-before.bin").read_bytes()
        child = {k: val for k, val in os.environ.items() if not k.startswith(("LARP_", "PUFFIN_", "VKD3D_", "RUST_LOG"))}
        child.update(meta["env"])
        with patch.object(v, "cache_state", return_value=(state, raw)), patch.object(v.os, "environ", child):
            with patch.dict(os.environ, {"LARP_SUBMIT_TIMINGS": "1"}), self.assertRaises(ValueError):
                v.snapshot(root, PLAN, "before")
            v.snapshot(root, PLAN, "before")
            with self.assertRaises(ValueError):
                v.snapshot(root, PLAN, "after")
            (root / "pid").write_text("333")
            write(root / "exit.json", {"status": 0, "marks": 6})
            v.snapshot(root, PLAN, "after")
            self.assertEqual(v.snapshots(root, PLAN, meta, "A")[0]["state"], state)
