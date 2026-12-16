"""Synthetic receipt mutations. No SDK, compiled artifacts or device access."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from native.fullscreen.direct import generate as gen, verify as audit


def fixture(mode, n):
    samples, stages = [], []
    clock = 2**62
    batches = ["ABCD", "EFGH", "IMJN", "KOLP"]
    if n:
        orders = ("ABDC", "BCAD", "CDBA", "DACB")
        batches.extend(orders)
        for b in range(n):
            order = orders[b % 4]
            active_first = (b % 8) in (1, 3, 4, 6)
            for issued in ((order, "AAAA") if active_first else ("AAAA", order)):
                stamps = []
                for label in issued:
                    cost = dict(A=200, B=100, C=120, D=90)[label]
                    if b == 0 and label == "B":
                        cost = 800
                    stamps.extend((clock, clock + cost))
                    clock += cost + 100
                samples.append(dict(block=b, labels=order, issued=issued, timestamps=stamps,
                                    mhz=[2400, 2401], local_used=1, local_budget=10))
                batches.append(issued)
        batches.extend(batches[:4])
    for b, order in enumerate(batches):
        final = n and b >= len(batches) - 4
        for i, label in enumerate(order):
            if label in "BFIJKL":
                t = 10 * len(stages) + 1
                stages.append(dict(label=label, batch=b, position=i, slot=72 + 23 * (len(stages) % 8),
                                   retire=b + (4 if final else 3), qpc=[t, t + 1, t + 3]))
    sha, *challenges = audit.EVIDENCE[mode]
    return dict(format="direct-grading-1", synthetic=True, filmic=mode, width=2560, height=1440,
                seed=517, frequency_hz=1_000_000, blocks=n, payload_sha256=gen.base.OUTPUT[mode],
                programs=list(gen.PROGRAMS.values()), output_sha256=sha, packet_sha256=gen.base.LANES,
                controls=[dict(changed=x, sha256=h) for x, h in challenges], raw_shifts=[4, 12, 8],
                shift_word=527364, binding_checks=2 if n else 1, verified_images=4 * len(batches),
                exact_match=True, samples=samples, staged=stages, cpu_hz=10_000_000)


class DirectTests(unittest.TestCase):
    def test_each_size_and_all_original_receipts(self):
        for mode in (0, 1):
            for n in (0, 8, 16, 24, 32):
                out = audit.inspect(fixture(mode, n), mode, n)
                cost = out["staging"]
                self.assertEqual(len(cost["ticks"]), 16 + n if n else 6)
                if not n:
                    self.assertIsNone(cost["timed_draw_prep_us"])
                    self.assertNotIn("median_us", out)
                    continue
                self.assertEqual(cost["timed_draw_prep_us"]["copy"]["n"], n)
                self.assertAlmostEqual(cost["timed_draw_prep_us"]["total"]["mean"], 0.3)
                self.assertEqual(out["median_us"]["direct"], 100)
                self.assertEqual(out["direct_vs_pct"]["original"]["all_original_max_abs"], 0)
                self.assertEqual(out["direct_vs_pct"]["original"]["actual"], [300] + [-50] * (n-1))
                self.assertEqual(out["active_ticks"][0]["B"], 800)

    def test_every_ring_record_checked_including_challenges_and_warmup(self):
        for i in range(24):
            data = fixture(1, 8)
            data["staged"][i]["slot"] += 23
            with self.assertRaises(ValueError):
                audit.inspect(data, 1, 8)
        for field, bad in (("position", 3), ("label", "B"), ("batch", 0), ("retire", 8),
                           ("qpc", [12, 11, 14]), ("qpc", [1, 2, 3])):
            data = fixture(1, 8)
            data["staged"][1][field] = bad
            with self.subTest(field=field), self.assertRaises(ValueError):
                audit.inspect(data, 1, 8)

    def test_drop_or_corrupt_whole_checks_or_individual_controls(self):
        for key, bad in (("format", "compact-grading-1"), ("programs", list(gen.base.PROGRAMS.values())),
                         ("raw_shifts", [4, 8, 12]), ("shift_word", 0x01080C04), ("exact_match", 1),
                         ("binding_checks", 1), ("verified_images", 111), ("staged", []),
                         ("output_sha256", audit.EVIDENCE[1][0])):
            data = fixture(0, 8)
            data[key] = bad
            with self.subTest(key=key), self.assertRaises(ValueError):
                audit.inspect(data, 0, 8)
        for i in range(5):
            data = fixture(0, 8)
            data["controls"][i]["changed"] ^= 1
            with self.assertRaises(ValueError):
                audit.inspect(data, 0, 8)

    def test_reject_clock_and_schedule_damage_but_keep_zero_tick_cpu_costs(self):
        data = fixture(1, 8)
        data["staged"][0]["qpc"] = [1, 1, 1]
        self.assertEqual(audit.inspect(data, 1, 8)["staging"]["all_us"]["total"]["min"], 0)
        for bad in ("issued", "timestamps", "mhz", "block"):
            d = fixture(1, 8)
            d["samples"][0][bad] = dict(issued="ABDC", timestamps=[0] * 8, mhz=[0], block=1)[bad]
            with self.assertRaises(ValueError):
                audit.inspect(d, 1, 8)


if __name__ == "__main__":
    unittest.main()
