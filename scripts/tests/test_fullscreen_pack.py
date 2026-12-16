"""Offline FSR1/FSP1 checks. PUFFIN_FULLSCREEN_EXE adds a CPU-only C++ parser check."""

from contextlib import redirect_stdout
from copy import deepcopy
import hashlib
import io
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from native.fullscreen import inventory, pack, stage, summarize, variants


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

    def test_variant_preserves_raw_shift_and_binding_order(self):
        source = variants.ref.SHADER.read_text(encoding="utf-8")
        for typed in (False, True):
            code, cbvs, tsrvs = variants.variant(source, typed)
            self.assertEqual(cbvs, ["128 1 42", "129 1 41", "130 1 40"])
            self.assertEqual(len(tsrvs), 20 if typed else 0)
            self.assertEqual(code.count("ResourceDescriptorHeap["), 3 if typed else 23)
            self.assertIn("uint4(displayRows[2].w, displayRows[3].xyz)", code)
            for word in ("expWord", "frmWord", "toneWord"):
                self.assertIn(f"raw_shift({word})", code)
            if typed:
                self.assertEqual(tsrvs[3], "3 0 21 tex2darray")
                self.assertEqual(tsrvs[-1], "19 1 33 tex2d")

    def test_capture_inventory_cannot_enable_replay(self):
        report = ("FS_PROBE_1\ncomplete=false\nreplay_allowed=false\nvertex=7affbd5bbaa830f3\n"
                  "pixel=7c649c422f6208e4\ndraw=[3, 1, 0, 0]\npixel_blake3=104f3b4fe5710bbb" + "a" * 48)
        self.assertEqual(inventory.parse(report)["complete"], "false")
        for bad in (report.replace("false", "true"), report + "\npixel=duplicate",
                    report.replace("104f3b4fe5710bbb", "0" * 16)):
            with self.assertRaises(ValueError):
                inventory.parse(bad)

    def test_probed_arguments_check_exact_draw_and_input_ranges(self):
        header = ("FS_PROBE_2\ncomplete=false\nreplay_allowed=false\nvertex=7affbd5bbaa830f3\n"
                  "pixel=7c649c422f6208e4\npixel_blake3=" + inventory.ORIGINAL + "\ntopology=Some(4)\n")
        direct = header + "draw_kind=direct\ndraw=[3, 1, 7, 14]\nvertex_capacity=10"
        indexed = (header + "draw_kind=indexed\ndraw=[3, 1, 5, 17, 22]\nvertex_capacity=65553\n"
                   "index_format=57\nindex_bytes=16")
        self.assertEqual(inventory.invocation(inventory.parse(direct))["args"], [3, 1, 7, 14])
        self.assertEqual(inventory.invocation(inventory.parse(indexed))["args"], [3, 1, 5, 17, 22])
        for bad in (direct.replace("PROBE_2", "PROBE_1"), direct.replace("7, 14", "8, 14"),
                    direct.replace(inventory.ORIGINAL, inventory.ORIGINAL[:16] + "0" * 48),
                    direct.replace("Some(4)", "Some(5)"), direct.replace("1, 7", "true, 7"),
                    direct.replace("7, 14", "7, 4294967296"), direct + "\nindex_format=57",
                    indexed.replace("65553", "65552"), indexed.replace("=57", "=42"),
                    indexed.replace("=16", "=15"), indexed.replace("=16", "=14"),
                    indexed.replace("5, 17", "5, -1"), indexed.replace("3, 1", "6, 1"),
                    indexed.replace("indexed", "indirect"), indexed.replace("1, 5", "1, 4294967295"),
                    indexed.replace("=57", "=42").replace("=16", "=32").replace("65553", "4294967295")):
            with self.subTest(report=bad), self.assertRaises(ValueError):
                inventory.parse(bad)

    def test_observed_strip_keeps_first_vertex_and_rejects_expansion(self):
        data = ("FS_PROBE_2\ncomplete=false\nreplay_allowed=false\nvertex=7affbd5bbaa830f3\n"
                "pixel=7c649c422f6208e4\npixel_blake3=" + inventory.ORIGINAL + "\ntopology=Some(5)\n"
                "title_topology=5\nexpanded=false\ndraw_kind=direct\ndraw=[3, 1, 3, 0]\nvertex_capacity=6")
        self.assertEqual(inventory.invocation(inventory.parse(data)),
                         dict(kind="direct", args=[3, 1, 3, 0], vertex_capacity=6, topology=5))
        for a, b in (("Some(5)", "Some(4)"), ("title_topology=5", "title_topology=4"),
                     ("title_topology=5\n", ""), ("expanded=false", "expanded=true"),
                     ("expanded=false\n", ""), ("capacity=6", "capacity=5"),
                     (", 3, 0]", ", 0, 0]"), (", 3, 0]", ", 3, 1]"),
                     ("direct", "indexed"), ("[3, 1", "[4, 1")):
            with self.subTest(change=a), self.assertRaises(ValueError):
                inventory.parse(data.replace(a, b))

    def test_lookup_indices_derive_from_original_shader(self):
        layout = pack.ref.reference(pack.ref.SHADER.read_text(encoding="utf-8"))[1]
        indices = [v["offset"] // 32 + (1024 if v["table"] == "B" else 512) for v in layout]
        words = [0x8000000a, 18, 19, 999999, *range(22)]
        data = {f"recording_view[{i}]": "None" for i in range(26)}
        data.update(table_words=json.dumps(words), table_indices=json.dumps(indices),
                    pixel_words=json.dumps([0] * 8 + [512 * 32, 1024 * 32, 0, 0]))
        data["recording_view[1]"] = "Some((18, 0, 0, Constant(123, 256)))"
        result = inventory.tables(data)
        self.assertEqual(result["inline_constants"], ["mainRows"])
        self.assertEqual(result["constant_bytes"]["jitterRows"],
                         {"needed": 72, "guest": 256, "guest_alignment_mod_256": 123})
        self.assertEqual(result["slot_number_agreements"], 1)
        self.assertEqual(result["null_or_clamped"], ["expBuf"])
        indices[0] += 1
        with self.assertRaises(ValueError):
            inventory.tables({**data, "table_indices": json.dumps(indices)})

    def test_inventory_validates_both_images_and_never_authorizes_loading(self):
        with tempfile.TemporaryDirectory() as temporary:
            folder = Path(temporary)
            report = ("FS_PROBE_1\ncomplete=false\nreplay_allowed=false\nvertex=7affbd5bbaa830f3\n"
                      "pixel=7c649c422f6208e4\ndraw=[3, 1, 0, 0]\npixel_blake3=104f3b4fe5710bbb" + "a" * 48 +
                      "\nwidth=1\nheight=1\nformat=28\nrow_bytes=4\nmissing=raw_shifts\n"
                      "table_words=unavailable\npresents_at_record=3\n")
            for name, blob in (("before", b"1234"), ("after", b"5678")):
                (folder / (name + ".bin")).write_bytes(blob)
                try:
                    import blake3
                    digest = blake3.blake3(blob).hexdigest()
                except ImportError:
                    digest = hashlib.sha256(blob).hexdigest()
                report += f"{name}_blake3={digest}\n"
            (folder / "inventory.txt").write_text(report, encoding="utf-8")
            result = inventory.inspect(folder)
            self.assertTrue(result["target_changed"])
            self.assertFalse(result["replay_allowed"])
            self.assertFalse(result["complete"])
            (folder / "after.bin").write_bytes(b"567")
            with self.assertRaises(ValueError):
                inventory.inspect(folder)

    def test_candidate_requires_both_paths_and_unchanged_sidecars(self):
        name = "cbv-typed"
        source = variants.ref.SHADER.read_text(encoding="utf-8")
        code, cbvs, tsrvs = variants.variant(source, True)
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            candidate = root / name
            candidate.mkdir()
            for label, data in zip(("vertex", "translated"), self.shaders):
                (root / (label + ".dxil")).write_bytes(data)
            (root / (name + ".hlsl")).write_text(code, encoding="utf-8")
            shader = candidate / (variants.STEM + ".dxil")
            shader.write_bytes(self.shaders[2])
            for suffix, rows in (("cbvs", cbvs), ("tsrvs", tsrvs)):
                (candidate / (variants.STEM + "." + suffix)).write_text("\n".join(rows), encoding="ascii")
            manifest = root / (name + ".json")
            manifest.write_text(json.dumps({"files": stage.inventory(candidate)}), encoding="utf-8")
            for filmic in (False, True):
                for inline in (False, True):
                    with redirect_stdout(io.StringIO()):
                        pack.create(root, filmic, "small", 31, shader, 2, inline)
                    mode = "filmic" if filmic else "legacy"
                    label = name + "-" + ("inline-" if inline else "") + mode
                    body = (root / (label + ".fsr")).read_bytes()
                    result = dict(self.result, format="FSP1", blocks=0, samples=[], filmic=int(filmic),
                                  variant=2, inline_cb=int(inline), payload_sha256=body[-32:].hex())
                    path = root / (label + "-result.json")
                    path.write_text(json.dumps(result), encoding="utf-8")
            baseline = self.result["replacement_sha256"]
            self.assertEqual(stage.approved(root, name, baseline)[1], (257, 193, 31))
            for key, value in (("inline_cb", 0), ("negative_control_rejected", False),
                               ("output_sha256", "b" * 64), ("variant", 1)):
                path.write_text(json.dumps({**result, key: value}), encoding="utf-8")
                with self.assertRaises(ValueError):
                    stage.approved(root, name, baseline)
            path.write_text(json.dumps(result), encoding="utf-8")
            (candidate / (variants.STEM + ".cbvs")).write_text("128 1 41", encoding="ascii")
            manifest.write_text(json.dumps({"files": stage.inventory(candidate)}), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "sidecar mismatch"):
                stage.approved(root, name, baseline)

    def test_check_psv_before_staging(self):
        records = [(2, 0, 0, 0, 13, 0), (2, 1, 128, 128, 13, 0), (3, 2, 0, 0, 4, 0)]
        records.extend((4, 1, reg, reg, 11, 0) for reg in (252, 253))
        records.extend((1, 0, reg, reg, 14, 0) for reg in range(3))
        psv = struct.pack("<3I", 0, len(records), 24) + b"".join(struct.pack("<6I", *row) for row in records)
        part = struct.pack("<4sI", b"PSV0", len(psv)) + psv
        data = b"DXBC" + bytes(20) + struct.pack("<3I", len(part) + 36, 1, 36) + part
        variants.audit_psv(data, ["128 1 42"], ["0 1 23 tex3d"])
        for body, cbvs, tsrvs in ((data, [], ["0 1 23 tex3d"]), (data, ["128 1 42"], ["0 1 23 tex2d"]),
                                  (data[:-1], [], []), (data.replace(b"PSV0", b"DXIL"), [], [])):
            with self.assertRaises(ValueError):
                variants.audit_psv(body, cbvs, tsrvs)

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
