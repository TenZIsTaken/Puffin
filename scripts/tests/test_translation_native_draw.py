"""Synthetic draw-record receipts and independently retained scene digests."""
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_native_draw as report


def mock_scene(seed, number):
    # Keep order and parser mutation cases cheap. The real generator is
    # checked separately against independent C++ oracle digests below.
    return f"{seed * 64 + number:064x}", f"{seed * 128 + number:064x}"


def synthetic(mode="measure", blocks=1, seed=517):
    if mode != "measure":
        blocks = 0
    rows = []
    if mode != "cpu":
        rows.append("adapter=Synthetic device")
    rows.append(f"synthetic seed={seed} blocks={blocks} tiles=4096 covered=147456 pixels=262144 "
                f"bank_bytes=262144 bank_sha256={report.banks(seed)[0]}")
    plans = (
        ("split", 28, 0, 4096, 8192, 81920, 0, 16384, 0),
        ("combined", 28, 0, 4096, 4096, 81920, 0, 16384, 0),
        ("cbv", 10, 1048576, 4096, 0, 0, 4096, 16384, 327680),
        ("indexed", 2, 1048576, 4096, 0, 0, 4096, 0, 458752),
        ("native", 4, 393216, 1, 0, 0, 0, 2, 393216),
    )
    for number in range(10 * blocks + 1):
        a, b = mock_scene(seed, number)
        rows.append(f"scene pass={number} rows_sha256={a} expected_sha256={b}")
        if mode == "cpu":
            break
        if not number:
            rows.extend((
                "device vendor=1 device=2 luid_high=-1 luid_low=5 queue=direct timestamp_hz=100000000",
                "banks allocation_bytes=262144 staging_setup_bytes=262144 heap_slots=4 descriptor_step=32",
                "output target_allocation=4194304 readback_allocation=4194304 query_readback_allocation=65536",
            ))
            for name, size, allocation, *_ in plans:
                rows.append(f"arm={name} root_dwords={size} upload_capacity={allocation} upload_allocation={allocation}")
            order = range(5)
        else:
            base = (0, 1, 4, 2, 3)
            if (number - 1) % 10 >= 5:
                base = base[::-1]
            order = [(i + number - 1) % 5 for i in base]
        for position, arm in enumerate(order):
            name, _, _, draws, constants, words, cbvs, srvs, upload = plans[arm]
            if mode == "gpu":
                rows.append(f"statistics arm={name} vertices=16384 primitives=8192 vs=16384 ps=147456")
            tag = "sample" if number else "warm" if mode == "measure" else "verified"
            line = (f"{tag} pass={number} position={position} arm={name} draws={draws} constants={constants} "
                    f"inline_dwords={words} cbvs={cbvs} srvs={srvs} upload_bytes={upload}")
            if number:
                elapsed = (arm + 1) * (1000 + number)
                stage = 50 if upload else 0
                ticks = (arm + 1) * (100 + number)
                line += (f" cpu_ns={elapsed} upload_ns={stage} record_submit_ns={elapsed-stage} "
                         f"thread_cycles={elapsed*4} direct_ticks={ticks} coarse=0")
            rows.append(line)
    count = 0 if mode == "cpu" else 5 + blocks * 50
    rows.append(f"pass mode={mode} seed={seed} verified={count} samples={blocks*50} coarse_samples=0")
    return ("\r\n".join(rows) + "\r\n").encode()


class Generator(unittest.TestCase):
    def test_reference_digests(self):
        self.assertEqual(report.banks(20261216)[0],
                         "c672117621cce64e042ce093d3741128ea7f6f73aacadd8a32e71159e727ea80")
        self.assertEqual(report.scene(20261216, 0), (
            "7c9036309e3f0c9694fffac6d53d2cdf756b00e388345724455f0e7531f0dd26",
            "54d20ef3d7420c5661513c2beea1278419b04d5d0063c48a574d707c9c8aba25"))
        self.assertEqual(report.scene(26783812, 1), (
            "b128c5f1787ac7002753fdb728d293e4e9989964c4c95cefd9c027a78a754b02",
            "d6ce3b3618f88eb7355595d1c42614c65ee690857a38e339547810ffb3a2e151"))


class Receipts(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.raw = synthetic()
        cls.gpu = synthetic("gpu")

    def setUp(self):
        p = patch.object(report, "scene", mock_scene)
        p.start()
        self.addCleanup(p.stop)

    def reject(self, old, new, raw=None, **kwargs):
        raw = self.raw if raw is None else raw
        self.assertIn(old, raw)
        with self.assertRaises(ValueError):
            report.parse(raw.replace(old, new, 1), **kwargs)

    def test_all_modes_and_balanced_blocks(self):
        self.assertIsNone(report.parse(synthetic("cpu"), mode="cpu")["device"])
        self.assertEqual(report.parse(self.gpu, mode="gpu")["setup"][3]["statistics"]["ps"], 147456)
        for blocks in (1, 2, 3):
            r = report.parse(synthetic(blocks=blocks), seed=517, blocks=blocks, hz=100000000)
            self.assertEqual(len(r["observations"]), 50 * blocks)
            self.assertEqual(len(r["scenes"]), 1 + 10 * blocks)
            self.assertFalse(r["score"])

    def test_independent_clocks_and_paired_statistics(self):
        result = report.parse(self.raw)
        self.assertEqual(len(result["setup"]), 5)
        summaries = result["timing"]
        self.assertEqual(summaries["split"]["median"]["cpu_ns"], 1005.5)
        self.assertEqual(summaries["combined"]["median"]["direct_ns"], 2110)
        self.assertEqual(summaries["indexed"]["median_paired_ratio_to_native"]["direct_ticks"], .8)
        self.assertEqual(summaries["cbv"]["median_paired_ratio_to_split"]["thread_cycles"], 3)
        self.assertEqual(summaries["native"]["median"]["upload_ns"], 50)
        self.assertEqual(summaries["native"]["median"]["record_submit_ns"], 4977.5)

    def test_task_and_command_mutations(self):
        for old, new in ((b"verified=55", b"verified=50"), (b"blocks=1", b"blocks=0"),
                         (b"tiles=4096", b"tiles=4000"), (b"draws=1 ", b"draws=4096 "),
                         (b"srvs=2 ", b"srvs=3 "), (b"inline_dwords=81920", b"inline_dwords=81919"),
                         (b"upload_bytes=458752", b"upload_bytes=327680"), (b"cbvs=4096", b"cbvs=0"),
                         (b"constants=8192", b"constants=4096"), (b"root_dwords=10", b"root_dwords=20"),
                         (b"heap_slots=4", b"heap_slots=1"), (b"upload_capacity=393216", b"upload_capacity=0"),
                         (b"target_allocation=4194304", b"target_allocation=0")):
            self.reject(old, new)
        for field in (b"vertices=16384", b"primitives=8192", b"vs=16384", b"ps=147456"):
            self.reject(field, field.split(b"=")[0] + b"=1", raw=self.gpu, mode="gpu")

    def test_digest_and_seed_mutations(self):
        self.reject(report.banks(517)[0].encode(), b"0" * 64)
        for digest in mock_scene(517, 10):
            self.reject(digest.encode(), b"1" * 64)
        self.reject(b"seed=517", b"seed=0517")
        for settings in (dict(seed=518), dict(blocks=2), dict(hz=1), dict(mode="gpu")):
            with self.assertRaises(ValueError):
                report.parse(self.raw, **settings)

    def test_timestamps_and_accounting(self):
        for old, new in ((b"cpu_ns=1001", b"cpu_ns=1002"), (b"upload_ns=0", b"upload_ns=1"),
                         (b"record_submit_ns=1001", b"record_submit_ns=0"),
                         (b"timestamp_hz=100000000", b"timestamp_hz=0"),
                         (b"thread_cycles=4004", b"thread_cycles=0"), (b"coarse=0", b"coarse=1"),
                         (b"direct_ticks=101", b"direct_ticks=31"),
                         (b"direct_ticks=101", b"direct_ticks=3000000001"),
                         (b"coarse_samples=0", b"coarse_samples=1")):
            self.reject(old, new)

    def test_order_and_truncation(self):
        lines = self.raw.splitlines(keepends=True)
        for invalid in (lines[:-1], lines + lines[-1:], lines[:13] + lines[14:],
                        lines[:17] + [lines[18], lines[17]] + lines[19:], lines[:1] + lines):
            with self.assertRaises(ValueError):
                report.parse(b"".join(invalid))
        self.reject(b"sample pass=10", b"sample pass=9")
        self.reject(b"position=0", b"position=1")
        self.reject(b"scene pass=0", b"scene pass=1")
        with self.assertRaises(ValueError):
            report.parse(self.raw[:-1])

    def test_campaign_requires_identical_device(self):
        files = {"cpu.log": synthetic("cpu"), "gpu-01.log": self.gpu, "measure-01.log": self.raw}
        def analyze(path, **options):
            return report.parse(files[path.name], **options)
        with patch.object(report, "analyze", analyze):
            checked = report.campaign(Path("."), cpu_seed=517, seed=517)
            self.assertEqual(checked["measured"]["certificate"]["samples"], 50)
            files["gpu-01.log"] = self.gpu.replace(b"luid_low=5", b"luid_low=6")
            with self.assertRaises(ValueError):
                report.campaign(Path("."), cpu_seed=517, seed=517)


if __name__ == "__main__":
    unittest.main()
