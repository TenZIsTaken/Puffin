"""Offline schedule and receipt mutations. No graphics APIs or game inputs."""

from collections import Counter
from copy import deepcopy
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from native.fullscreen.standalone import generate, verify


def synthetic(mode=0, blocks=8):
    # Constructed metadata for validator tests only.
    out = dict(format="compact-grading-1", synthetic=True, filmic=mode, width=2560, height=1440, seed=517,
               blocks=blocks, packet_sha256=generate.LANES, payload_sha256=generate.OUTPUT[mode],
               programs=list(generate.PROGRAMS.values()), output_sha256="0"*64, controls=[],
               raw_shifts=[4, 12, 8], binding_checks=2 if blocks else 1, exact_match=True,
               verified_images=48+blocks*8 if blocks else 16, frequency_hz=1_000_000, samples=[])
    for index, active in enumerate((True, True, bool(mode), True, not mode)):
        out["controls"].append(dict(changed=123 if active else 0, sha256=(str(index+1) if active else "0")*64))
    tick = 1
    for b in range(blocks):
        labels = ("ABDC", "BCAD", "CDBA", "DACB")[b % 4]
        phases = (labels, "AAAA") if b % 8 in (1, 3, 4, 6) else ("AAAA", labels)
        for issued in phases:
            timestamps = []
            for arm in issued:
                start = tick + 50
                tick = start + dict(A=100, B=90, C=80, D=75)[arm]
                timestamps.extend([start, tick])
            out["samples"].append(dict(block=b, labels=labels, issued=issued, timestamps=timestamps,
                                       mhz=[1900, 1901], local_used=1, local_budget=4))
    return out


class Checks(unittest.TestCase):
    def test_every_position_and_every_ordered_transition(self):
        orders = verify.ORDERS
        for slot in zip(*orders):
            self.assertEqual(sorted(slot), list("ABCD"))
        self.assertEqual(Counter(pair for row in orders for pair in zip(row, row[1:])),
                         Counter((a, b) for a in "ABCD" for b in "ABCD" if a != b))
        for b in (8, 16, 24, 32):
            phases = Counter((s["labels"], i % 2) for i, s in enumerate(synthetic(blocks=b)["samples"])
                             if s["issued"] != "AAAA")
            self.assertEqual(len(phases), 8)
            self.assertEqual(set(phases.values()), {b // 8})

    def test_paired_ratio_and_no_timing_preflight(self):
        for mode in range(2):
            self.assertNotIn("median_us", verify.inspect(synthetic(mode, 0), mode, 0))
            result = verify.inspect(synthetic(mode), mode, 8)
            self.assertEqual(result["median_us"]["compact"], 80)
            self.assertEqual(result["median_us"]["native_fixed"], 75)
            self.assertAlmostEqual(result["compact_vs_pct"]["original"]["paired_median"], -20)
            self.assertAlmostEqual(result["compact_vs_pct"]["three_cbv"]["paired_median"], -100/9)
            self.assertEqual(result["compact_vs_pct"]["native_fixed"]["all_original_max_abs"], 0)

    def test_identity_refusals(self):
        data = synthetic()
        for k, v in [
            ("seed", 518), ("width", 257), ("filmic", True), ("payload_sha256", generate.OUTPUT[1]),
            ("programs", data["programs"][::-1]), ("packet_sha256", "a"*64), ("exact_match", 1),
            ("verified_images", 111), ("binding_checks", 1), ("raw_shifts", [0, 12, 8]),
            ("frequency_hz", 0), ("controls", data["controls"][:-1]), ("samples", data["samples"][:-1]),
        ]:
            with self.subTest(name=k), self.assertRaises(ValueError):
                verify.inspect({**data, k: v}, 0, 8)
        for index in range(5):
            bad = deepcopy(data)
            bad["controls"][index]["changed"] ^= 123
            with self.assertRaises(ValueError):
                verify.inspect(bad, 0, 8)

    def test_timing_and_phase_refusals(self):
        for k, v in [
            ("labels", "ABCD"), ("issued", "AAAA"), ("timestamps", [0]*8),
            ("timestamps", list(range(8))), ("timestamps", list(range(1234, 1241))),
            ("timestamps", [1000, 1001, 1003, 1002, 1004, 1005, 1006, 1007]),
            ("block", 1), ("local_budget", 0), ("mhz", [-1, 900]),
        ]:
            bad = synthetic()
            bad["samples"][1][k] = v
            with self.subTest(name=k), self.assertRaises(ValueError):
                verify.inspect(bad, 0, 8)
        with self.assertRaises(ValueError):
            verify.inspect(synthetic(blocks=4), 0, 4)
        with self.assertRaises(ValueError):
            verify.inspect(synthetic(blocks=8), 0, 0)
