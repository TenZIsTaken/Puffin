"""Offline same-command-list comparison and refusal cases."""
import hashlib
import itertools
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

    def test_compact_requires_all_gpu_words_and_precise_shift_indices(self):
        words = self.words[:3] + [7, 1_000_011, 0xffffffff, *range(20)]
        indices = words[3:] + [0]
        compact = dict(self.fields, twin_blake3=inventory.COMPACT, submission_receipt="launcher",
                       table_words=json.dumps(words), twin_indices=json.dumps(indices),
                       twin_gpu_indices=json.dumps(indices), raw_shift_slots="[7,1000011,2097151]",
                       raw_shift_bytes="[4,8,12]")
        result = inventory.twin(compact, self.hashes, True)
        self.assertEqual(result["packed_indices"], 23)
        self.assertEqual(result["raw_shift_bytes"], [4, 8, 12])
        for field in ("twin_indices", "twin_gpu_indices"):
            for i in range(24):
                changed = indices.copy()
                changed[i] ^= 1
                with self.subTest(field=field, lane=i), self.assertRaises(ValueError):
                    inventory.twin({**compact, field: json.dumps(changed)}, self.hashes, True)
        for key, bad in (
            ("twin_blake3", inventory.TRIAL), ("raw_shift_slots", "[7,999999,999999]"),
            ("submission_receipt", "none"), ("raw_shift_bytes", "[4,8,16]"), ("raw_shift_bytes", "[0,8]"),
        ):
            with self.subTest(key=key), self.assertRaises(ValueError):
                inventory.twin({**compact, key: bad}, self.hashes, True)
        for key in inventory.PACKED_FIELDS:
            with self.subTest(key=key), self.assertRaises(ValueError):
                inventory.twin({k: v for k, v in compact.items() if k != key}, self.hashes, True)

    def bundle(self, first=606784, slots=None, shifts=(4, 8, 12)):
        if slots is None:
            slots = list(range(737855, 737878))
        indices = json.dumps([*slots, 0])
        return dict(self.fields, twin_blake3=inventory.BUNDLE, submission_receipt="launcher",
                    table_words=json.dumps([*self.words[:3], *slots]),
                    twin_indices=indices, twin_gpu_indices=indices, raw_shift_slots=json.dumps(slots[:3]),
                    raw_shift_bytes=json.dumps(shifts), twin_bundle_first=str(first), twin_bundle_count="23",
                    twin_bundle_bias=str(int.from_bytes(bytes(shifts), "little")))

    def test_bundle_uses_only_dynamic_singles_and_original_shift_order(self):
        for first in (606784, 737832):
            for shifts in itertools.product((0, 4, 8, 12), repeat=3):
                fields = self.bundle(first, shifts=shifts)
                result = inventory.twin(fields, self.hashes, True)
                self.assertTrue(result["exact"])
                self.assertEqual(result["shader_blake3"], inventory.BUNDLE)
                self.assertEqual(result["packed_indices"], 23)
                self.assertEqual(result["bundle_first"], first)
                self.assertEqual(result["bundle_count"], 23)
                self.assertEqual(result["bundle_bias"], int(fields["twin_bundle_bias"]))
                self.assertEqual(result["raw_shift_bytes"], list(shifts))
        self.assertFalse(inventory.twin(fields, dict(self.hashes, trial="2"), True)["exact"])
        with self.assertRaises(ValueError):
            inventory.twin(fields, self.hashes, False)
        for bad in (0, 606782, 606783, 737833, 737855, 999999, 2**32 - 1):
            with self.subTest(first=bad), self.assertRaises(ValueError):
                inventory.twin(self.bundle(bad), self.hashes, True)

    def test_bundle_source_region_disjointness_and_valid_repetition(self):
        first = 610000
        slots = list(range(737855, 737878))
        for lane in range(23):
            for bad in (0, 606782, 606783, 999999, 1000000, 2**32 - 1, first + lane):
                altered = slots.copy()
                altered[lane] = bad
                with self.subTest(lane=lane, slot=bad), self.assertRaises(ValueError):
                    inventory.twin(self.bundle(first, altered), self.hashes, True)
        # Both boundaries immediately outside the leased range and both
        # legal source extremes. Repeated equivalent descriptors may bind.
        slots[:6] = [first - 1, first + 23, 606784, 999998, 999998, 999998]
        self.assertTrue(inventory.twin(self.bundle(first, slots), self.hashes, True)["exact"])
        slots[1] = slots[0]
        fields = self.bundle(first, slots, (4, 4, 8))
        self.assertTrue(inventory.twin(fields, self.hashes, True)["exact"])
        with self.assertRaisesRegex(ValueError, "reused descriptor"):
            inventory.twin(self.bundle(first, slots), self.hashes, True)
        slots[6] = slots[3]  # Texture2DArray vs Texture2D
        with self.assertRaisesRegex(ValueError, "reused descriptor"):
            inventory.twin(self.bundle(first, slots, (4, 4, 8)), self.hashes, True)

    def test_bundle_membership_and_decimal_fields_are_strict(self):
        fields = self.bundle()
        compact = {k: v for k, v in fields.items() if k not in inventory.BUNDLE_FIELDS}
        compact["twin_blake3"] = inventory.COMPACT
        self.assertTrue(inventory.twin(compact, self.hashes, True)["exact"])
        for field in inventory.BUNDLE_FIELDS | inventory.PACKED_FIELDS:
            with self.subTest(missing=field), self.assertRaises(ValueError):
                inventory.twin({k: v for k, v in fields.items() if k != field}, self.hashes, True)
        for field in inventory.BUNDLE_FIELDS:
            value = fields[field]
            for bad in ("0" + value, "+" + value, " " + value, value + " ", value + "\n",
                        value + ".0", str(2**32), "-1", int(value), True, "２３"):
                with self.subTest(field=field, bad=bad), self.assertRaises(ValueError):
                    inventory.twin({**fields, field: bad}, self.hashes, True)
            for other in (compact, self.fields):
                with self.subTest(variant=other["twin_blake3"], field=field), self.assertRaises(ValueError):
                    inventory.twin({**other, field: value}, self.hashes, True)
        with self.assertRaises(ValueError):
            inventory.twin(dict(fields, twin_bundle_extra="1"), self.hashes, True)
        with self.assertRaisesRegex(ValueError, "unexpected fixed-table"):
            inventory.parse("FS_PROBE_3\ntwin_bundle_count=23\n")

    def test_bundle_rechecks_each_mirror_lane_and_raw_read(self):
        fields = self.bundle()
        for key in ("twin_indices", "twin_gpu_indices", "table_words", "raw_shift_bytes", "raw_shift_slots"):
            original = json.loads(fields[key])
            for i in range(len(original)):
                changed = original.copy()
                changed[i] ^= 4
                with self.subTest(key=key, i=i), self.assertRaises(ValueError):
                    inventory.twin({**fields, key: json.dumps(changed)}, self.hashes, True)
        for key, bad in (
            ("twin_bundle_count", "22"), ("twin_bundle_count", "24"),
            ("twin_bundle_bias", str(0x04080C)), ("twin_bundle_bias", str(0x010C0804)),
            ("submission_receipt", "absent"), ("shift_buffer_bound", "false"),
            ("twin_blake3", inventory.COMPACT), ("twin_blake3", inventory.TRIAL),
        ):
            with self.subTest(key=key, value=bad), self.assertRaises(ValueError):
                inventory.twin({**fields, key: bad}, self.hashes, True)
        for shift in (1, 3, 7, 16, 255):
            with self.assertRaises(ValueError):
                inventory.twin(self.bundle(shifts=(0, shift, 4)), self.hashes, True)

    def test_bundle_end_to_end_requires_receipt_and_cannot_authorize_replay(self):
        try:
            from blake3 import blake3
        except ImportError:
            self.skipTest("blake3 unavailable")
        layout = inventory.ref.reference(inventory.ref.SHADER.read_text(encoding="utf-8"))[1]
        fields = dict(self.bundle(), list="132", topology="Some(4)", title_topology="4",
                      expanded="false", draw_kind="direct", vertex_capacity="3")
        fields["table_indices"] = json.dumps([v["offset"] // 32 + (1024 if v["table"] == "B" else 512)
                                              for v in layout])
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "grade.fsprobe"
            path.mkdir()
            for name in ("before", "after", "repeat", "trial"):
                data = b"original" if name == "before" else b"rendered"
                (path / f"{name}.bin").write_bytes(data)
                fields[name + "_blake3"] = blake3(data).hexdigest()
            payload = ("FS_PROBE_3\n" + "".join(f"{k}={v}\n" for k, v in fields.items())).encode()
            report = path / "inventory.txt"
            report.write_bytes(payload)
            log = path.parent / "launcher.log"
            log.write_text(f"fullscreen recording closed once list=132 inventory={blake3(payload).hexdigest()}\n",
                           encoding="utf-8")
            result = inventory.inspect(path)
            self.assertTrue(result["twin"]["exact"])
            self.assertEqual(result["twin"]["bundle_bias"], 0x0C0804)
            self.assertFalse(result["replay_allowed"] or result["complete"])
            report.write_bytes(payload.replace(b"twin_bundle_first=606784", b"twin_bundle_first=606785"))
            with self.assertRaisesRegex(ValueError, "receipt"):
                inventory.inspect(path)

    def test_inventory_requires_final_recording_receipt_after_first_fence(self):
        try:
            from blake3 import blake3
        except ImportError:
            self.skipTest("blake3 unavailable")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "grade.fsprobe"
            path.mkdir()
            log = path.parent / "launcher.log"
            data = ("FS_PROBE_3\ncomplete=false\nreplay_allowed=false\nsubmission_receipt=launcher\n"
                    "list=382\nvertex=7affbd5bbaa830f3\npixel=7c649c422f6208e4\npixel_blake3="
                    + inventory.ORIGINAL + "\ntopology=Some(5)\ntitle_topology=5\nexpanded=false\n"
                    "draw_kind=direct\ndraw=[3, 1, 3, 0]\nvertex_capacity=6\nmissing=raw_shifts\n"
                    "width=1\nheight=1\nformat=24\nrow_bytes=4\ntable_words=unavailable\npresents_at_record=7\n")
            for name, blob in (("before", b"1234"), ("after", b"5678")):
                (path / (name + ".bin")).write_bytes(blob)
                data += f"{name}_blake3={blake3(blob).hexdigest()}\n"
            report = path / "inventory.txt"
            report.write_bytes(data.encode())
            digest = blake3(data.encode()).hexdigest()
            good = f"2026-12-16T00:00:00Z INFO test: fullscreen recording closed once list=382 inventory={digest}\n"
            log.write_text(good, encoding="utf-8")
            self.assertEqual(inventory.inspect(path)["recording"],
                             dict(list=382, submissions=1, inventory_blake3=digest))
            for invalid in ("", good * 2, good.replace("list=382", "list=381"), good.replace("once", "twice"),
                            good + "fullscreen recording submitted again list=382\n", good.replace(digest, "b" * 64)):
                log.write_text(invalid, encoding="utf-8")
                with self.assertRaises(ValueError):
                    inventory.inspect(path)
            log.write_text(good, encoding="utf-8")
            report.write_bytes(data.replace("\n", "\r\n").encode())
            with self.assertRaisesRegex(ValueError, "receipt"):
                inventory.inspect(path)
            for bad in (data.replace("PROBE_3", "PROBE_2"), data.replace("list=382", "list=0"),
                        data.replace("list=382", f"list={2**64}"), data.replace("submission_receipt=launcher\n", "")):
                with self.assertRaises(ValueError):
                    inventory.parse(bad)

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
