"""Offline FSR1 checks. PUFFIN_FULLSCREEN_EXE adds a CPU-only C++ parser check."""

from contextlib import redirect_stdout
from copy import deepcopy
import hashlib
import io
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from native.fullscreen import pack, summarize


class PackChecks(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Dummy containers are for the pack readers only. Never submit them to a driver.
        cls.shaders = [b"DXBC" + bytes([i]) * 28 for i in range(3)]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for name, blob in zip(("vertex", "translated", "native"), cls.shaders):
                (root / (name + ".dxil")).write_bytes(blob)
            with redirect_stdout(io.StringIO()):
                pack.create(root, True, "small", 31)
            cls.data = (root / "filmic.fsr").read_bytes()
        cls.result = {
            "format": "FSR1", "synthetic": True, "filmic": 1, "width": 257, "height": 193, "seed": 31,
            "blocks": 8, "frequency_hz": 1000000, "exact_match": True, "negative_control_rejected": True,
            "payload_sha256": cls.data[-32:].hex(), "output_sha256": "a" * 64,
            "replacement_sha256": hashlib.sha256(cls.shaders[1]).hexdigest(),
            "native_sha256": hashlib.sha256(cls.shaders[2]).hexdigest(), "samples": [],
        }
        for b in range(8):
            order = ("ABBA", "BAAB")[b % 2]
            for phase in ("aa", "ab"):
                cls.result["samples"].append(dict(
                    phase=phase, block=b, labels=order, mhz=[1800, 1815], local_used=100, local_budget=400,
                    ticks=[15 if phase == "ab" and label == "B" else 20 for label in order],
                ))

    def test_block_order(self):
        report = summarize.analyze(self.data, self.result, 8)
        self.assertEqual(report["verdict"], "inconclusive")
        self.assertEqual(report["mhz_range"], [1800, 1815])
        self.assertEqual(report["local_budget_peak_pct"], 25)
        self.assertEqual(report["ab"]["interval_95_pct"], [-25, -25])
        self.assertEqual(report["raw_direction"], "shorter")

    def test_identity_and_negative_control(self):
        for key, bad in (("filmic", 0), ("width", 2560), ("negative_control_rejected", False),
                         ("exact_match", 1), ("native_sha256", "b" * 64), ("blocks", 16)):
            with self.assertRaises(ValueError):
                summarize.analyze(self.data, {**self.result, key: bad}, 8)
        for bad in (self.data[:-1], self.data + b"\0"):
            with self.assertRaises(ValueError):
                summarize.analyze(bad, self.result, 8)

    def test_invalid_sample(self):
        for key, bad in (("labels", "BAAB"), ("phase", "ab"), ("ticks", [1, 1, 1, 0]), ("mhz", [1])):
            report = deepcopy(self.result)
            report["samples"][0][key] = bad
            with self.assertRaises(ValueError):
                summarize.analyze(self.data, report, 8)

    @unittest.skipUnless(os.getenv("PUFFIN_FULLSCREEN_EXE"), "optional native FSR1 reader")
    def test_cpp_reader_rejects_invalid_sizes_and_indices_even_with_valid_checksums(self):
        def check(payload, valid):
            with tempfile.TemporaryDirectory() as temp:
                path = Path(temp) / "cpu-only.fsr"
                path.write_bytes(payload + hashlib.sha256(payload).digest())
                proc = subprocess.run([os.environ["PUFFIN_FULLSCREEN_EXE"], "--check", path], capture_output=True)
                self.assertEqual(proc.returncode, 0 if valid else 1, proc.stderr.decode(errors="replace"))

        body = self.data[:-32]
        check(body, True)
        check(body[:-1], False)
        check(body + b"\0", False)
        first = 20 + 3 * (4 + 32)
        for offset in (4, 8, 20, first, first + 4, first + 8, first + 20):
            data = bytearray(body)
            struct.pack_into("<I", data, offset, 0xffffffff)
            check(data, False)
