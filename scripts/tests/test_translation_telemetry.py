import csv
from datetime import datetime, timedelta, timezone
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_telemetry import EVENTS, GPU, PROCESS, analyze
from translation_route import STICK_X


class RouteTelemetryTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        start = datetime(2026, 12, 15, 23, 59, 30, tzinfo=timezone.utc)
        with (self.root / "launcher.log").open("w") as log:
            for t, x in zip((0, 30, 40, 70, 80, 110), STICK_X):
                stamp = (start + timedelta(seconds=t)).strftime("%Y-%m-%dT%H:%M:%S.000Z")
                print(f"{stamp} INFO input script: frame {100 + 30*t}, {t}.0 s: stick r {x} 0", file=log)
        with (self.root / "gpu.csv").open("w", newline="") as gpu, \
                (self.root / "memory-1.csv").open("w", newline="") as host:
            g, h = csv.writer(gpu), csv.writer(host)
            g.writerow(["timestamp", "name", "driver_version", *GPU,
                        *("clocks_event_reasons." + key for key in EVENTS)])
            h.writerow(["utc", "pid", *PROCESS])
            for t in range(-1, 111):
                stamp = start + timedelta(seconds=t)
                local = (stamp + timedelta(minutes=60)).strftime("%Y/%m/%d %H:%M:%S.000")
                g.writerow([local, "test", "123", 100+t, 300, 70, 98, 10, 2000, 9000, 4096,
                            "Active" if t == 40 else "Not Active", "Not Active", "Not Active"])
                h.writerow([stamp.isoformat(), 901, 1000+t, 800, 7000, 4000])

    def test_half_open_segments_and_explicit_utc_offset(self):
        result = analyze(self.root, 60)
        route = result["segments"]["Route"]
        self.assertEqual(route["gpu"]["samples"], 110)
        self.assertEqual(route["gpu"]["power_w"]["mean"], 154.5)
        self.assertEqual(route["host"]["private_mib"]["max"], 1109)
        self.assertEqual(result["segments"]["Hold 1"]["gpu"]["sw_power_cap_samples"], 0)
        self.assertEqual(result["segments"]["Pan 2"]["gpu"]["sw_power_cap_samples"], 1)
        with self.assertRaisesRegex(ValueError, "no samples"):
            analyze(self.root, 0)

    def test_missing_telemetry_is_never_reported_as_zero(self):
        path = self.root / "gpu.csv"
        path.write_text(path.read_text().replace("Not Active", "[N/A]", 1))
        with self.assertRaisesRegex(ValueError, "unavailable event"):
            analyze(self.root, 60)

    def test_reject_mixed_processes_and_duplicate_time(self):
        path = self.root / "memory-1.csv"
        original = path.read_text()
        path.write_text(original.replace("901,", "902,", 1))
        with self.assertRaisesRegex(ValueError, "different sources"):
            analyze(self.root, 60)
        path.write_text(original + original.splitlines()[-1])
        with self.assertRaisesRegex(ValueError, "non-increasing"):
            analyze(self.root, 60)
