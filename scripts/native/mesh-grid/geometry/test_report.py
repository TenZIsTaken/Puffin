"""Offline synthetic inputs and mutation checks for the mesh geometry report."""
from hashlib import sha256
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import report

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
import translation_mesh_exports as model


COUNTS = (
    ((1, 1), (2, 1), (3, 1), (4, 2)),
    ((31, 33), (32, 32), (33, 31), (65, 63)),
    ((63, 65), (64, 64), (65, 64), (127, 128)),
    ((95, 97), (96, 96), (97, 95), (128, 128)),
)
FULL = (54165, 2868125, 5790305, 7503850) * 2
TRIANGLES = (5, 159, 321, 416) * 2
ACTIVE = (3, 159, 321, 416) * 2
ARMS = ("original", "shared", "native32", "native128", "audit32", "audit128")
JOBS = ("full", "tile", "small_draws", "sustained")
SQUARE = ((0, 1, 3, 2), (1, 2, 0, 3), (2, 3, 1, 0), (3, 0, 2, 1))


def make_pack():
    buf = bytearray(b"MSGRID01")
    for typed in (0, 1):
        for k, counts in enumerate(COUNTS):
            data = model.pack(counts, bool(typed), k*4).resources
            buf += struct.pack("<10I", typed, k*4, *data[model.USER].data)
            for pair in counts:
                buf += struct.pack("<II", *pair)
            for key in (*range(11), model.ROOT, model.TABLE):
                r = data[key]
                buf += struct.pack(f"<{2+len(r.data)}I", r.kind, len(r.data), *r.data)
    return bytes(buf)


def transcript(mode="measure", square=SQUARE):
    rows = [f"pack={report.PACK} pixel={report.PIXEL}"]
    rows.extend(f"arm={arm} ms_sha256={report.MODULES[arm]}" for arm in ARMS)
    rows.append("preflight=cpu groups=32 vertices=1812 triangles=1802 nondegenerate=1798 full_visits=32432890")
    if mode == "cpu":
        return "\n".join(rows + ["pass mode=cpu"]) + "\n"
    rows.append("adapter=NVIDIA GeForce RTX 5070 Ti")
    start = 100000

    def emit(phase, sweep, case, job, audit=None):
        nonlocal start
        order = (audit,) if audit is not None else square[(sweep+case+job) % 4]
        y = 128 if job == 3 else 1
        calls = 128 if job == 2 else 1
        repeats = 128 if job >= 2 else 1
        visits = repeats * (ACTIVE[case]*256 if job else FULL[case])
        for slot, arm in enumerate(order):
            row = (f"phase={phase} pass={sweep} case={case} workload={JOBS[job]} slot={slot}"
                   f" arm={ARMS[arm]} calls={calls} y={y} visits={visits}")
            if phase == "verify":
                ms = (512, 512, 128, 512, 128, 512)[arm] * repeats
                row += f" ms={ms} primitives={TRIANGLES[case]*repeats} ps={visits}"
            else:
                ticks = (1000, 2000, 3000, 4000)[arm] + sweep*100 + case*10 + job
                # Preserve one extreme interval to distinguish median paired ratios
                # from the ratio of two separately computed medians.
                if (sweep, case, job, arm) == (0, 0, 0, 1):
                    ticks += 80000
                row += f" start={start} end={start+ticks} ticks={ticks}"
                start += ticks + 100
            rows.append(row + " image=exact")

    for case in range(8):
        emit("verify", 0, case, 0, 4)
        emit("verify", 0, case, 0, 5)
        for job in range(4):
            emit("verify", 0, case, job)
    if mode == "device":
        rows += ["preflight=device exports=16 images=144 gpu_hz=1000000000 passes=0",
                 "pass mode=device verified=144 measured=0 pixels_checked=9437184"]
    else:
        rows.append("preflight=device exports=16 images=144 gpu_hz=1000000000 passes=4")
        for sweep in range(4):
            for i in range(8):
                for j in range(4):
                    emit("measure", sweep, (sweep+i) % 8, (sweep+i+j) % 4)
        rows.append("pass mode=measure verified=144 measured=512 pixels_checked=42991616")
    return "\n".join(rows) + "\n"


class GeometryReportTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.pack = make_pack()
        cls.samples = report.read_pack(cls.pack)
        cls.text = transcript()

    def reject(self, old, new):
        self.assertTrue(old in self.text, f"missing test field {old}")
        with self.assertRaises(ValueError):
            report.parse(self.text.replace(old, new, 1), self.samples)

    def test_geometry(self):
        self.assertEqual(tuple(s.full for s in self.samples), FULL)
        self.assertEqual(tuple(s.active for s in self.samples), ACTIVE)
        self.assertEqual(tuple(s.triangles for s in self.samples), TRIANGLES)
        self.assertEqual(tuple(s.tile for s in self.samples), tuple(x * 256 for x in ACTIVE))
        self.assertEqual(sum(s.vertices for s in self.samples), 1812)
        for data in (self.pack[:-1], self.pack+b"\0", self.pack[:99]+b"\xff"+self.pack[100:]):
            with self.assertRaises(ValueError):
                report.read_pack(data)

    def test_modes_are_exclusive(self):
        for mode in ("cpu", "device", "measure"):
            text = transcript(mode)
            self.assertEqual(report.parse(text, self.samples, mode)["mode"], mode)
            for unsupported in set(("cpu", "device", "measure", "auto")) - {mode}:
                with self.assertRaises(ValueError):
                    report.parse(text, self.samples, unsupported)

    def test_median_sweeps_and_outlier(self):
        r = report.parse(self.text, self.samples, detail=True)
        self.assertFalse(r["score"])
        self.assertEqual(len(r["observations"]), 512)
        self.assertEqual(r["pixels_checked"], 42991616)
        self.assertEqual(r["below_one_us"], 0)
        full = r["workloads"]["full"]
        self.assertEqual(full["arms"]["original"]["sweep_ticks"], [8280, 9080, 9880, 10680])
        self.assertAlmostEqual(full["arms"]["original"]["median_us"], 9.48)
        self.assertEqual(full["arms"]["shared"]["sweep_ticks"], [96280, 17080, 17880, 18680])
        ratios = full["duration_ratios"]["shared_over_original"]
        self.assertEqual(ratios["paired"], [96280/8280, 17080/9080, 17880/9880, 18680/10680])
        self.assertAlmostEqual(ratios["median_paired"], (17080/9080 + 17880/9880)/2)
        self.assertEqual(r["workloads"]["small_draws"]["visits_per_arm_sweep"], 58916864)
        self.assertEqual(r["workloads"]["small_draws"]["calls_per_arm_sweep"], 1024)
        self.assertEqual(r["workloads"]["sustained"]["calls_per_arm_sweep"], 8)

    def test_paths_and_adapter_flush(self):
        rows = self.text.splitlines()
        rows.insert(0, rows.pop(8))
        raw = ("\r\n".join(rows) + "\r\n").encode("utf-8-sig")
        with TemporaryDirectory() as tmp:
            log, data = Path(tmp)/"fixture.log", Path(tmp)/"fixture.bin"
            log.write_bytes(raw)
            data.write_bytes(self.pack)
            r = report.analyze(log, data)
            self.assertEqual(r["log_sha256"], sha256(raw).hexdigest())
            self.assertNotIn("observations", r)
            log.write_bytes(b"a" * (256*1024+1))
            with self.assertRaises(ValueError):
                report.analyze(log, data)

    def test_hardware_and_program_identity(self):
        for value in (report.PACK, report.PIXEL, *report.MODULES.values(), report.ADAPTER):
            self.reject(value, "0" * len(value))
        self.reject("gpu_hz=1000000000", "gpu_hz=100000000")
        self.reject("gpu_hz=1000000000", "gpu_hz=0")

    def test_material_and_preflight(self):
        for old, new in (("vertices=1812", "vertices=1811"), ("nondegenerate=1798", "nondegenerate=1802"),
                         ("ms=128", "ms=512"), ("primitives=5 ", "primitives=3 "),
                         ("ps=54165", "ps=54166"), ("visits=768 ", "visits=1280 "),
                         ("visits=13631488", "visits=106496"), ("calls=1 y=128", "calls=128 y=1"),
                         ("arm=audit32", "arm=native32"), ("images=144", "images=143"),
                         ("exports=16", "exports=15"), ("passes=4", "passes=0"),
                         ("image=exact", "image=mismatch"), ("checked=42991616", "checked=42991615")):
            with self.subTest(field=old):
                self.reject(old, new)

    def test_row_integrity(self):
        rows = self.text.splitlines(keepends=True)
        for i in (2, 8, 10, 25, 153, 154, 512, 665):
            for replacement in ([], [rows[i], rows[i]], [rows[i+1], rows[i]]):
                n = 2 if replacement == [rows[i+1], rows[i]] else 1
                with self.assertRaises(ValueError):
                    report.parse("".join(rows[:i]+replacement+rows[i+n:]), self.samples)
        for text in (self.text[:-1], self.text + "\n", self.text + self.text,
                     self.text + "geometry rejected\n", self.text.replace("image=exact\npass", "image=wrong\npass")):
            with self.assertRaises(ValueError):
                report.parse(text, self.samples)

    def test_clock_integrity(self):
        for value in ("0 end=1000 ticks=1000", "100000 end=100000 ticks=0",
                      "100000 end=99999 ticks=1", "100000 end=101000 ticks=1001",
                      "100000 end=101000 ticks=01000",
                      "18446744073709551615 end=18446744073709552615 ticks=1000"):
            self.reject("100000 end=101000 ticks=1000", value)
        self.reject("start=101100 end=183100", "start=100999 end=182999")
        self.reject("start=190400 end=192401", "start=1000 end=3001")

    def test_balance_invariant_independent_of_scheduler(self):
        # Mutation of both expected scheduler and receipt must still fail the
        # coverage and ordered-pair checks.
        for broken in ((SQUARE[0],)*4, tuple(tuple((i+j) % 4 for j in range(4)) for i in range(4))):
            def changed(sweep, case, job):
                row = broken[(sweep+case+JOBS.index(job)) % 4]
                return tuple(ARMS[i] for i in row)
            with patch.object(report, "sequence", changed):
                with self.assertRaisesRegex(ValueError, "imbalance|predecessors"):
                    report.parse(transcript(square=broken), self.samples)


if __name__ == "__main__":
    unittest.main()
