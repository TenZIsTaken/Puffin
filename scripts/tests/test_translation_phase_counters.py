"""Synthetic diagnostics. No graphics driver or GPU required."""
from copy import deepcopy
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_phase_counters as pc


def fixture():
    # Eight 300 ms lists reach the cutoff, three 10 ms lists drain.
    proof = dict(last_fence=33, qpc_hz=10_000_000, gpu_hz=1_000_000_000, preflight_words=14912)
    lines = ["phase_begin arm=A domain=1 slots=4 dispatches_per_list=32 groups=256 target_ms=2200",
             "calibration which=before qpc_before=9999900 gpu=999999900 cpu=9999999 qpc_after=10000000",
             "calibration which=after qpc_before=34300100 gpu=3430020000 cpu=34300200 qpc_after=34300201"]
    for i in range(11):
        start = 10_000_000 + min(i, 8) * 3_000_000 + max(i-8, 0) * 100_000
        end = start + (3_000_000 if i < 8 else 100_000)
        lines.append(f"interval={i} arm=A slot={i%4} fence={34+i} submit_qpc={start} "
                     f"observed_qpc={end+1} gpu_start={start*100} gpu_end={end*100}")
    lines.append("phase_complete=1 arm=A submits=11 dispatches=352 qpc_start=10000000 qpc_end=34300001 "
                 "gpu_start=1000000000 gpu_end=3430000000 gpu_busy=2430000000 verified_words=4195328")
    trace = dict(arm="A", meta=dict(period_s=0.125, optional=["SM_CYCLES_ACTIVE"],
                 energy=True, qpc_hz=proof["qpc_hz"]), samples=[])
    for i in range(23):
        t = 8_750_000 + 1_250_000 * i
        row = dict(start=t, end=t+50, power_mw=125000, clock_mhz=2850, observed=t+200,
                   energy=dict(start=t+90, end=t+100, mj=100000+15000*i))
        if i:
            row.update(required={k: dict(status="ok", unit="pct", value=float(i)) for k in pc.METRICS},
                       extra={"SM_CYCLES_ACTIVE": dict(status="ok", unit="cycles", value=400000*i)})
        trace["samples"].append(row)
    return proof, lines, trace


class CounterTests(unittest.TestCase):
    def setUp(self):
        self.proof, self.lines, self.trace = fixture()
        self.phase = pc.window(self.lines, "A", self.proof)

    def test_whole_intervals_only(self):
        result = pc.summarize(self.trace, self.phase)
        self.assertEqual(result["first_interval_end_index"], 3)
        self.assertEqual(result["last_interval_end_index"], 20)
        self.assertEqual(result["interval_count"], 18)
        self.assertEqual(result["seconds"], 2.25)
        self.assertEqual(result["weighted_means"]["SM_UTIL"], 11.5)
        self.assertEqual(result["device_energy_delta_mj"], 270000)
        self.assertNotIn("SM_CYCLES_ACTIVE", result["weighted_means"])
        self.assertFalse(result["unavailable"])
        self.assertEqual(self.phase["timed_fraction"], 1.0)

    def test_missing_optional_metrics(self):
        rows = self.trace["samples"]
        rows[1]["extra"]["SM_CYCLES_ACTIVE"] = {"status": "metric:3"}
        rows[1]["energy_error"] = 3
        for row in rows[1:]:
            del row["energy"]
        for row in rows[2:]:
            row["extra"].clear()
        result = pc.summarize(self.trace, self.phase)
        self.assertEqual(result["unavailable"], {"SM_CYCLES_ACTIVE": "metric:3"})
        self.assertNotIn("device_energy_delta_mj", result)
        rows[-1]["extra"] = rows[1]["extra"]
        with self.assertRaises(ValueError):
            pc.summarize(self.trace, self.phase)

    def test_mutation_and_clock_guards(self):
        for i, old, new in [(0, "arm=A", "arm=C"), (0, "groups=256", "groups=254"),
                            (1, "cpu=9999999", "cpu=8900000"), (2, "gpu=343002", "gpu=344002"),
                            (3, "slot=0", "slot=1"), (4, "interval=1", "interval=0"),
                            (4, "fence=35", "fence=36"), (5, "gpu_start=16", "gpu_start=15"),
                            (6, "gpu_end=22", "gpu_end=23"), (-1, "verified_words=41", "verified_words=42"),
                            (-1, "submits=11", "submits=7"), (-1, "gpu_busy=24", "gpu_busy=25")]:
            with self.subTest(index=i, mutation=new):
                lines = list(self.lines)
                lines[i] = lines[i].replace(old, new)
                self.assertNotEqual(lines, self.lines)
                with self.assertRaises(ValueError):
                    pc.window(lines, "A", self.proof)

    def test_no_torn_or_foreign_series(self):
        for change in (lambda r: r.__delitem__(slice(0, 3)),
                       lambda r: r.__delitem__(slice(7, 9)),
                       lambda r: r[4].update(start=1),
                       lambda r: r[-1].update(observed=False),
                       lambda r: r[10]["energy"].update(mj=0),
                       lambda r: r[4]["required"]["SM_UTIL"].update(unit="other"),
                       lambda r: r[9]["required"]["SM_UTIL"].update(value=float("nan")),
                       lambda r: r[-1]["required"]["SM_UTIL"].update(value=101),
                       lambda r: r[7]["required"].pop("FP16_UTIL"),
                       lambda r: r[8].update(clock_mhz=-1)):
            trace = deepcopy(self.trace)
            change(trace["samples"])
            with self.assertRaises((ValueError, KeyError)):
                pc.summarize(trace, self.phase)

    def test_exclusive_evidence_files(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "test.json"
            pc.dump(path, self.trace)
            with self.assertRaises(FileExistsError):
                pc.dump(path, {})
            self.assertEqual(pc.read(path), self.trace)
            path.write_text('{"mark":1,"mark":2}', encoding="ascii")
            with self.assertRaises(ValueError):
                pc.read(path)
            path.write_text(json.dumps([float("inf")]), encoding="ascii")
            with self.assertRaises(ValueError):
                pc.read(path)


if __name__ == "__main__":
    unittest.main()
