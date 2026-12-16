"""Focused, CPU-only tests for the receipt parser. No device or shader compiler."""

import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("mesh_bind_verify", Path(__file__).with_name("verify.py"))
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)


def fixture():
    hashes = [f"{n:064x}" for n in range(83)]
    order = ["ABC", "CBA", "BCA", "ACB", "CAB", "BAC"]
    lines = ["adapter=10de:2c05 wave=32 gpu_hz=1000000000", "qpc_hz=10000000 controls=matched"]
    for n, sha in enumerate(hashes):
        groups = 48 if n >= 75 else 1
        count = 1560 if n < 64 else 7864344 if n < 75 else 73752
        lines.append(f"checked={n} order={order[n % 6]} fence={n+2} invocations={128 * groups} "
                     f"primitives={groups} verified_words={count} sha256={sha}")
    lines.append("preflight_words=87197640 complete=1")
    tick = 1
    fence = 84
    for rotation in range(2):
        for n in range(6):
            for domain in ([0, 1] if n % 2 == 0 else [1, 0]):
                tags = order[n] if domain == 0 else order[n-3]
                for control in ([0, 1] if domain == rotation else [1, 0]):
                    fence += 1
                    arms = "AAA" if control else tags
                    ticks = []
                    for arm in arms:
                        ticks.append(str(tick))
                        tick += {"A": 4000, "B": 2000, "C": 8000}[arm]
                        ticks.append(str(tick))
                    pack = "0,0,0,0" if control else "0,10,20,30"
                    lines.append(f"domain={domain} block={n+6*rotation} null={control} order={tags} "
                                 f"arms={arms} fence={fence} verified_words=295008 "
                                 f"ticks={','.join(ticks)} pack={pack}")
    lines.append("timed_words=14160384 blocks=48 draws=576 complete=1")
    return lines, hashes


class TestVerifier(unittest.TestCase):
    def test_schedule_and_arithmetic(self):
        report = verify.device(*fixture())
        for d in report["domains"].values():
            a = d["candidate"]
            self.assertEqual(len(d["observations"]), 24)
            self.assertEqual(a["cpu_pack"]["samples"], 48)
            self.assertEqual(a["cpu_pack"]["median_us"], 1.5)
            self.assertEqual(a["A"]["median_us"], 1)
            self.assertEqual(a["BA"]["median_percent"], -50)
            self.assertEqual(a["BA"]["lower"], 12)
            self.assertEqual(a["CA"]["median_percent"], 100)
            self.assertEqual(a["CB"]["median_percent"], 300)
            self.assertEqual(d["all_A_positions"]["BA"]["equal"], 12)

    def test_outlier_kept(self):
        lines, hashes = fixture()
        prefix, _ = lines[-2].split("ticks=")
        lines[-2] = prefix + "ticks=2000000,2010000,2020000,2030000,2040000,999999999 pack=0,0,0,0"
        d = verify.device(lines, hashes)["domains"]["eight"]
        self.assertGreater(d["observations"][-1]["us_per_dispatch"]["C"], 100_000)

    def test_corrupt_metadata_or_schedule(self):
        for line, valid, corrupt in (
            (0, "2c05", "ffff"), (0, "1000000000", "0"), (1, "10000000", "0"),
            (2, "fence=2", "fence=1"), (67, "invocations=128", "invocations=32"),
            (69, "verified_words=7864344", "verified_words=0"), (84, "48", "47"),
            (85, "complete=1", "complete=0"), (86, "domain=0", "domain=1"),
            (86, "order=ABC", "order=ACB"), (86, "arms=ABC", "arms=BCA"),
            (86, "fence=85", "fence=86"), (86, "verified_words=295008", "verified_words=295007"),
            (87, "null=1", "null=0"), (87, "arms=AAA", "arms=ABC"), (87, "pack=0", "pack=9"),
            (-1, "draws=576", "draws=575"),
        ):
            with self.subTest(line=line, valid=valid):
                lines, hashes = fixture()
                self.assertIn(valid, lines[line])
                lines[line] = lines[line].replace(valid, corrupt, 1)
                with self.assertRaises(ValueError):
                    verify.device(lines, hashes)

    def test_ordered_but_coalesced_times_are_rejected(self):
        rows = [{"order": order, "null": True,
                 "us_per_dispatch": dict(zip(order, (19.2, 0.024, 0.016)))}
                for order in verify.ORDERS * 2]
        with self.assertRaisesRegex(ValueError, "position skew"):
            verify.summary(rows, True)

    def test_timestamps(self):
        for replacement in ("0,0", "1,1", "2,1", "1,99999", "1,18446744073709551616", "1,-1"):
            lines, hashes = fixture()
            lines[86] = lines[86].replace("ticks=1,4001", "ticks=" + replacement)
            with self.assertRaises(ValueError):
                verify.device(lines, hashes)

    def test_completeness(self):
        lines, hashes = fixture()
        for invalid in [lines[1:], lines[:-1], lines + ["extra"], lines[:90] + lines[91:]]:
            with self.assertRaises(ValueError):
                verify.device(invalid, hashes)
        hashes[13] = hashes[14]
        with self.assertRaises(ValueError):
            verify.device(lines, hashes)
        with self.assertRaises(ValueError):
            verify.verify(("\n".join(lines) + "\n").encode())


if __name__ == "__main__":
    unittest.main()
