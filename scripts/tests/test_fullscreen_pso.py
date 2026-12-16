"""Independent synthetic PFPSO001 state, root, container and receipt checks."""

import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

try:
    from blake3 import blake3
except ImportError:
    blake3 = None

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from native.fullscreen import pso


def words(*values):
    return struct.pack(f"<{len(values)}I", *values)


def change(blob, offset, value):
    return blob[:offset] + words(value) + blob[offset+4:]


def seal(body):
    return b"DXBC" + pso.dxbc_checksum(body) + body


def container(*parts):
    start = 32 + len(parts)*4
    offsets = []
    chunks = b""
    for tag, payload in parts:
        offsets.append(start + len(chunks))
        chunks += tag + words(len(payload)) + payload
    return seal(words(1, start + len(chunks), len(offsets), *offsets) + chunks)


def root_bytes(table=False):
    # Versioned signature. All offsets are relative to the RTS0 data.
    params = [(1, 1, (0, 0, 12 if table else 4)), (2, 1, (128, 1, 4))]
    if table:
        params += [(0, 1, (0, 1, 0, 2, 2, 0))]
    params += [(1, 5, (0, 0, 12)), (0, 5, (0, 1, 252, 1, 4, 0)), (3, 5, (253, 1, 2))]
    bindings = details = b""
    pos = 24 + 12*len(params)
    for kind, visibility, data in params:
        cursor = pos + len(details)
        bindings += words(kind, visibility, cursor)
        if kind == 0:
            details += words(1, cursor + 8)
        details += words(*data)
    samplers = b"".join(words(f, 3, 3, 3, 0, 1, 1, 0, 0, 0x41400000, i, 0, 5)
                        for i, f in enumerate((0, 20, 21)))
    return words(2, len(params), 24, 3, pos + len(details), 0xf1d) + bindings + details + samplers


def state_bytes():
    blend = (0, 0) + 8*(0, 0, 2, 1, 1, 2, 1, 1, 4, 15)
    raster = (0xffffffff, 3, 1, 1, 0, 0, 0, 1, 0, 0, 0, 0)
    depth = (0, 0, 2, 0, 255, 0) + 2*(1, 1, 1, 8)
    desc = (0, 3, 1, 24, *([0]*7), 0, 1, 0, 0, 0, 0, 0, 0)
    layout = (1, 0, 16, 0, 0, 0, 0, 8)
    return b"PFPSO001" + words(*blend, *raster, *depth, *desc, *layout) + b"POSITION"


def stage_parts(mode):
    # Structural stand-ins only. Never accepted by the real digest pins.
    pixel = mode == "pixel"
    flags = struct.pack("<Q", 0 if mode == "table" else 1 << 25)
    head = 52 if pixel else 48
    rows = [words(2, 0, 0, 0, 13, 0)]
    if pixel:
        rows += [words(1, 0, r, r, 14, 0) for r in range(3)]
        rows += [words(4, 1, r, r, 11, 0) for r in (252, 253)]
    else:
        rows += [words(2, 1, 128, 128, 13, 0)]
        if mode == "table":
            rows += [words(3, 2, 0, 0, 2, 0)]
    psv = words(head) + bytes(head) + words(len(rows), 24) + b"".join(rows)
    dx = words(0x66 if pixel else 0x10066, 7) + b"DXIL" + words(0x106, 16, 4) + b"BC\xc0\xde"
    return {b"SFI0": flags, b"ISG1": b"I", b"OSG1": b"O", b"PSV0": psv, b"HASH": bytes(20), b"DXIL": dx}


class PipelineChecks(unittest.TestCase):
    def test_both_vs_layouts_and_distinct_filters(self):
        for mode, cost in (("indexed", 21), ("table", 30)):
            with self.subTest(mode=mode):
                root = container((b"RTS0", root_bytes(mode == "table")))
                info = pso.root(root, mode)
                self.assertEqual(info["dwords"], cost)
                self.assertEqual([s["filter"] for s in info["static_samplers"]], [0, 20, 21])
                self.assertEqual([s["max_lod"] for s in info["static_samplers"]], [12.0]*3)
                self.assertEqual([p["register"] for p in info["parameters"][-3:]], [0, 252, 253])
                self.assertEqual(info["parameters"][0]["words"], 4 if mode == "indexed" else 12)
                if mode == "table":
                    self.assertEqual(info["parameters"][2]["space"], 2)
                with self.assertRaises(ValueError):
                    pso.root(root, "indexed" if mode == "table" else "table")

    def test_resigned_malformed_root_and_substituted_sampler(self):
        raw = root_bytes()
        # Header, offsets, visibility, table count/range, flags, static sampler.
        changes = [(0, 1), (4, 0xffffffff), (8, 25), (12, 0), (16, 8), (20, 0xf1c),
                   (28, 5), (32, 96), (32, 0xfffffffc), (92, 3), (120, 2), (124, 120),
                   (132, 2), (136, 253), (144, 2), (148, 1), (160, 4), (164, 20),
                   (216, 21), (252, 0x7f800000), (256, 0), (264, 1)]
        for offset, value in changes:
            with self.subTest(offset=offset), self.assertRaises(ValueError):
                pso.root(container((b"RTS0", change(raw, offset, value))), "indexed")
        for data in (raw[:-4], raw + words(0), raw+b"\0"):
            with self.assertRaises(ValueError):
                pso.root(container((b"RTS0", data)), "indexed")

    def test_stage_contracts_and_no_hidden_chunks(self):
        for mode in ("indexed", "table", "pixel"):
            parts = stage_parts(mode)
            blob = container(*parts.items())
            pso.shader(blob, mode)
            for tag, bad in (
                (b"SFI0", words(0, 2)), (b"DXIL", change(parts[b"DXIL"], 0, 0x50066)),
                (b"DXIL", parts[b"DXIL"][:-1]), (b"PSV0", parts[b"PSV0"][:-4]),
                (b"PSV0", parts[b"PSV0"][:-4] + words(1)),
            ):
                with self.subTest(mode=mode, tag=tag), self.assertRaises(ValueError):
                    pso.shader(container(*{**parts, tag: bad}.items()), mode)
            duplicate = [*parts.items()][:-1] + [(b"PSV0", b"hidden")]
            for bad in (blob[:-1], blob + b"\0", change(blob, 4, 0),
                        seal(change(blob[20:], 12, 60)), container(*duplicate)):
                with self.assertRaises(ValueError):
                    pso.dxbc(bad)

    def test_all_state_slots_and_exact_float_bits(self):
        raw = state_bytes()
        for i, value in ((81, 3), (86, 0xfffffffe), (87, 0x80000000), (88, 0x40400000),
                         (106, 5), (118, 28), (119, 45)):
            raw = change(raw, 8+4*i, value)
        info = pso.state(raw)
        self.assertEqual(info["rasterizer"]["depth_bias"], -2)
        self.assertEqual(info["rasterizer"]["depth_bias_clamp_bits"], 0x80000000)
        self.assertEqual(info["rasterizer"]["slope_scaled_depth_bias"], 3.0)
        self.assertEqual(info["blend"]["render_targets"][-1]["write_mask"], 3)
        self.assertEqual(info["depth_stencil"]["back_face"]["stencil_pass_op"], 5)
        self.assertEqual(info["render_target_formats"], [24, 0, 0, 0, 0, 0, 0, 28])
        self.assertEqual(info["depth_stencil_format"], 45)
        self.assertEqual(info["input_layout"][0]["semantic"], "POSITION")
        json.dumps(info, allow_nan=False)

    def test_malformed_state_and_ineligible_active_channels(self):
        raw = state_bytes()
        for i, wrong in [(0, 1), (1, 2), (2, 1), (11, 14), (74, 12), (81, 16), (82, 2),
                         (87, 0x7fc00123), (88, 0xff800000), (89, 2), (92, 3), (94, 1),
                         (97, 1), (98, 256), (107, 9), (109, 2), (110, 2), (111, 28),
                         (118, 27), (119, 24), (121, 1), (123, 4), (126, 1), (127, 0),
                         (129, 6), (131, 4), (134, 9)]:
            with self.subTest(index=i), self.assertRaises(ValueError):
                pso.state(change(raw, 8+4*i, wrong))
        for bad in (raw[:-1], raw[:-1]+b"n", raw+b"\0", b"PFPSO002"+raw[8:]):
            with self.assertRaises(ValueError):
                pso.state(bad)


@unittest.skipUnless(blake3, "PSO receipt checks require blake3")
class Receipts(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.path = Path(temp.name)
        blobs = {
            "pso_root": container((b"RTS0", root_bytes())),
            "pso_vs": container(*stage_parts("indexed").items()),
            "pso_ps": container(*stage_parts("pixel").items()),
            "pso_state": state_bytes(),
        }
        self.fields = {}
        for key, blob in blobs.items():
            (self.path / pso.FILES[key][0]).write_bytes(blob)
            self.fields[key] = f"{len(blob)},{blake3(blob).hexdigest()}"
        self.lines = [f"{key}={receipt}\n" for key, receipt in self.fields.items()]
        self.receipt = self.path / "receipt.txt"
        self.receipt.write_text("".join(self.lines), encoding="ascii")
        self.pins = {
            key: (len(blob), blake3(blob).hexdigest()) for key, blob in blobs.items()
        }

    def test_rehashed_programs_cannot_replace_reviewed_pair(self):
        with self.assertRaisesRegex(ValueError, "reviewed original programs"):
            pso.inspect(self.path, self.fields)
        with patch.object(pso, "VS", {self.pins["pso_vs"]: "indexed"}):
            with self.assertRaisesRegex(ValueError, "reviewed original programs"):
                pso.inspect(self.path, self.fields)

    def test_offline_only_and_dynamic_cross_checks(self):
        self.assertEqual(pso.receipt(self.path), self.fields)
        fields = dict(self.fields, pixel_blake3=self.pins["pso_ps"][1],
                      vs_program_blake3=self.pins["pso_vs"][1], vs_addressing="indexed",
                      root_constants="Some((2, 12))", root_srvs="[(252, 3), (253, 4)]",
                      sample_mask="4294967295", format="24")
        with patch.object(pso, "VS", {self.pins["pso_vs"]: "indexed"}), \
             patch.object(pso, "PS", self.pins["pso_ps"]):
            result = pso.inspect(self.path, fields)
            self.assertFalse(result["replay_allowed"])
            self.assertEqual(result["files"].keys(), self.fields.keys())
            json.dumps(result, allow_nan=False)
            for key in fields.keys() - self.fields.keys():
                with self.subTest(key=key), self.assertRaisesRegex(ValueError, "contradicts"):
                    pso.inspect(self.path, {**fields, key: "mismatch"})

    def test_missing_duplicate_or_reordered_receipts(self):
        for lines in (self.lines[:-1], self.lines[::-1], self.lines + [self.lines[-1]],
                      self.lines[:-1] + [self.lines[0]], self.lines + ["\n"]):
            self.receipt.write_text("".join(lines), encoding="ascii")
            with self.assertRaises(ValueError):
                pso.receipt(self.path)
        for key, value in self.fields.items():
            for bad in (None, "0"+value, value.upper(), value+" ", "1,"+value.split(",")[1]):
                with self.subTest(key=key), self.assertRaisesRegex(ValueError, "malformed|size"):
                    pso.inspect(self.path, {**self.fields, key: bad})

    def test_hash_mismatch_or_ambiguous_files(self):
        for key, value in self.fields.items():
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "digest"):
                pso.inspect(self.path, {**self.fields, key: value.split(",")[0]+","+"0"*64})
        path = self.path / "PSO_misc.bin"
        path.write_bytes(b"ambiguous")
        with self.assertRaisesRegex(ValueError, "extra PSO file"):
            pso.inspect(self.path, self.fields)
        path.unlink()
        (self.path / "pso_state.bin").unlink()
        with self.assertRaisesRegex(ValueError, "missing"):
            pso.inspect(self.path, self.fields)

    def test_no_hardlinks(self):
        try:
            os.link(self.path / "pso_root.bin", self.path / "alias")
        except OSError:
            self.skipTest("temporary filesystem does not support hardlinks")
        with self.assertRaisesRegex(ValueError, "link"):
            pso.inspect(self.path, self.fields)


if __name__ == "__main__":
    unittest.main()
