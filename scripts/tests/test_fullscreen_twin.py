"""Offline same-command-list comparison and refusal cases."""
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from native.fullscreen import inventory


class TwinChecks(unittest.TestCase):
    def setUp(self):
        self.words = [0x80000010, 0x80000111, 0x80000120, *range(23)]
        self.fields = dict(
            width="2", height="1", format="28", row_bytes="8",
            pixel_blake3=inventory.ORIGINAL, twin_blake3=inventory.TRIAL, vertex="7affbd5bbaa830f3",
            pixel="7c649c422f6208e4", twin_heap_start="4096", shift_buffer_bound="true",
            draw="[3, 1, 0, 0]", complete="false", replay_allowed="false",
            missing="raw_shifts", presents_at_record="120",
            twin_direct="[true, false, true]", twin_expected=json.dumps(self.words[:3]),
            table_words=json.dumps(self.words), pixel_words=json.dumps([0] * 8 + [16384, 32768, 0, 0]),
        )
        self.fields.update({f"recording_view[{i}]": "None" for i in range(26)})
        for i, length in enumerate((1536, 80, 256)):
            address = 4096 + ((self.words[i] & 0x7fffffff) << 4)
            self.fields[f"recording_view[{i}]"] = f"Some(({i}, 0, 0, Constant({address}, {length})))"
        self.hashes = dict(before="0", after="1", repeat="1", trial="1")

    def test_stale_lookups_and_bad_offsets(self):
        self.assertTrue(inventory.twin(self.fields, self.hashes, True)["exact"])
        for key, bad in (
            ("twin_blake3", "a" * 64), ("pixel_blake3", "b" * 64),
            ("recording_view[0]", "None"), ("recording_view[2]", "Some((2, 0, 0, Constant(8704, 4)))"),
            ("twin_heap_start", "4112"), ("twin_direct", "[true, true, true]"),
            ("twin_direct", "[1, 0, 1]"), ("shift_buffer_bound", "false"),
            ("table_words", json.dumps([0, *self.words[1:]])), ("twin_unavailable", "unexpected"),
        ):
            with self.subTest(key=key), self.assertRaises(ValueError):
                inventory.twin({**self.fields, key: bad}, self.hashes, True)

    def test_failed_control_does_not_score_or_hide_divergence(self):
        for key in ("repeat", "before"):
            with self.assertRaises(ValueError):
                inventory.twin(self.fields, {**self.hashes, key: "2" if key == "repeat" else "1"}, True)
        with self.assertRaises(ValueError):
            inventory.twin(self.fields, self.hashes, False)
        report = inventory.twin(self.fields, {**self.hashes, "trial": "2"}, True)
        self.assertFalse(report["exact"])

    def test_four_images_and_corruption(self):
        try:
            from blake3 import blake3
        except ImportError:
            self.skipTest("blake3 unavailable")
        layout = inventory.ref.reference(inventory.ref.SHADER.read_text(encoding="utf-8"))[1]
        self.fields["table_indices"] = json.dumps([v["offset"] // 32 + (1024 if v["table"] == "B" else 512)
                                                   for v in layout])
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            for name in ("before", "after", "repeat", "trial"):
                data = b"abcdefgh" if name == "before" else b"ABCDEFGH"
                (path / f"{name}.bin").write_bytes(data)
                self.fields[name + "_blake3"] = blake3(data).hexdigest()
            (path / "inventory.txt").write_text(
                "FS_PROBE_1\n" + "".join(f"{k}={v}\n" for k, v in self.fields.items()), encoding="utf-8")
            report = inventory.inspect(path)
            self.assertTrue(report["twin"]["exact"])
            self.assertFalse(report["replay_allowed"] or report["complete"])
            self.assertEqual(report["image_sha256"]["trial"], hashlib.sha256(b"ABCDEFGH").hexdigest())
            (path / "trial.bin").write_bytes(b"ABCDefgh")
            with self.assertRaisesRegex(ValueError, "digest mismatch"):
                inventory.inspect(path)
