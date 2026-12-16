"""CPU-only checks. PUFFIN_FULLSCREEN_BUNDLE enables the private SDK receipt."""

import itertools
import os
from pathlib import Path
import re
import struct
import sys
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from native.fullscreen import bundle


def psv(records):
    """Minimal container to exercise only section and binding parsing."""
    data = struct.pack("<I52xII", 52, len(records), 24)
    data += b"".join(struct.pack("<6I", *row) for row in records)
    parts = ((b"SFI0", bytes(8)), (b"ISG1", bytes(4)), (b"OSG1", bytes(4)),
             (b"PSV0", data), (b"HASH", bytes(4)), (b"DXIL", bytes(4)))
    payload, offsets = b"", []
    for tag, content in parts:
        offsets.append(56 + len(payload))
        payload += struct.pack("<4sI", tag, len(content)) + content
    return struct.pack("<4s20x8I", b"DXBC", len(payload) + 56, 6, *offsets) + payload


class FixedBundle(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.source = bundle.ref.SHADER.read_text(encoding="utf-8")
        cls.native, cls.bindings = bundle.ref.reference(cls.source)
        cls.code = bundle.variant(cls.source)

    def test_all_64_packed_words_and_access_extents(self):
        seen = set()
        for shifts in itertools.product(range(0, 16, 4), repeat=3):
            word = bundle.packed(shifts)
            self.assertEqual(word.to_bytes(4, "little"), bytes((*shifts, 0)))
            seen.add(word)
            high = [0, 0, 0]
            for slot, delta, mask in bundle.RAW:
                offset = delta + ((word >> (slot * 8)) & 255)
                self.assertEqual(offset, shifts[slot] + delta)
                high[slot] = max(high[slot], offset + 4 * mask.bit_length())
            self.assertEqual(high, [4 + shifts[0], 1524 + shifts[1], 56 + shifts[2]])
        self.assertEqual(len(seen), 64)
        for bad in ([], [0, 4], [0] * 4, [1, 4, 8], [0, -4, 0], [0, 0, 16], [False, 0, 0], [0, 4.0, 8]):
            with self.assertRaises(ValueError):
                bundle.packed(bad)

    def test_register_order_matches_live_capture_and_original_samplers(self):
        capture = (ROOT / "crates/larp-gpu/src/draw/fullscreen_capture.rs").read_text(encoding="utf-8")
        table = capture.split("const ENTRIES:", 1)[1].split("];", 1)[0]
        entries = tuple((int(a), int(b)) for a, b in re.findall(r"\((\d+),\s*(\d+)\)", table))
        self.assertEqual(entries, bundle.ENTRIES)
        regs = re.findall(r"register\(([^)]+)\)", self.code)
        expected = [f"s{s}, space0" for s in range(3)] + [f"b{i}, space1" for i in range(128, 131)]
        expected += [f"t{i}, space2" for i in range(23)] + ["b131, space1"]
        self.assertEqual(regs, expected)
        self.assertIn("cbuffer Shifts : register(b131, space1) { uint packedShifts; };", self.code)
        self.assertEqual(self.code.count("packedShifts"), 4)
        self.assertNotRegex(self.code, r"ResourceDescriptorHeap|view_slot|raw_shift|t252|t253|tab[AB]\b")
        for i, name in enumerate(("exp", "frm", "tone")):
            self.assertIn(f"ByteAddressBuffer {name}Buf : register(t{i}, space2);", self.code)
        for i, binding in enumerate(self.bindings[6:], start=3):
            self.assertIn(f"{binding['kind']} fixed{i} : register(t{i}, space2);", self.code)

    def test_exact_reference_recovers_after_reversing_three_operands(self):
        body = self.code.split("float med3(", 1)[1]
        for actual, rebased in [
            ("expBuf.Load((packedShifts & 255u))", "expBuf.Load(0u)"),
            ("frmBuf.Load(1520u + ((packedShifts >> 8u) & 255u))", "frmBuf.Load(1520u + 0u)"),
            ("uint toneShift = ((packedShifts >> 16u) & 255u);", "uint toneShift = 0u;"),
        ]:
            self.assertEqual(body.count(actual), 1)
            body = body.replace(actual, rebased)
        self.assertEqual(body, self.native.split("float med3(", 1)[1])
        with self.assertRaises(ValueError):
            bundle.variant(self.source.replace("1520u + raw_shift", "1516u + raw_shift"))
        with patch.object(bundle, "ENTRIES", bundle.ENTRIES[::-1]), self.assertRaises(ValueError):
            bundle.variant(self.source)

    def test_psv_shape_and_alias_rejections(self):
        kinds = (11, 11, 11, 2, 2, 2, 7, 4, 2, 2, 1, 4, 2, 4, 2, 4, 4, 10, 2, 1, 10, 1, 2)
        records = [(2, 1, i, i, 13, 0) for i in range(128, 132)]
        records += [(1, 0, s, s, 14, 0) for s in range(3)]
        records += [(4 if t < 3 else 3, 2, t, t, k, 0) for t, k in enumerate(kinds)]
        data = psv(records)
        self.assertEqual(bundle.audit_psv(data), 30)
        for index, field in itertools.product(range(30), range(6)):
            altered = list(map(list, records))
            altered[index][field] ^= 1
            with self.assertRaises(ValueError):
                bundle.audit_psv(psv(altered))
        for bad in [data[:-1], data + bytes(4), data.replace(b"PSV0", b"DXIL"), psv(records[:-1]),
                    psv(records + records[:1]), psv(records[:-1] + records[:1]),
                    data[:36] + data[32:36] + data[40:]]:
            with self.assertRaises(ValueError):
                bundle.audit_psv(bad)

    @unittest.skipUnless(os.getenv("PUFFIN_FULLSCREEN_BUNDLE"), "optional private SDK receipt")
    def test_real_shift_uses_and_hidden_changes(self):
        folder = Path(os.environ["PUFFIN_FULLSCREEN_BUNDLE"])
        self.assertEqual(bundle.audit_psv((folder / "bundle.dxil").read_bytes()), 30)
        text = (folder / "bundle.asm").read_text(encoding="utf-8")
        native = (folder / "native.asm").read_text(encoding="utf-8")
        proof = bundle.audit_ir(text, native)
        self.assertEqual(tuple(proof["raw_lane_offset_mask"]), bundle.RAW)
        self.assertEqual(proof["cbv_loads"], {128: 41, 129: 1, 130: 3, 131: 3})
        self.assertEqual(len(proof["typed_view_sampler"]), 27)
        self.assertEqual(proof["compared_rows_including_labels"], 1327)
        self.assertEqual(proof["added_instructions"], 17)
        for old, new in [
            ("i32 13, i32 4 }", "i32 13, i32 16 }"),
            ("i32 131, i32 131, i32 1", "i32 131, i32 131, i32 2"),
            ("i32 22, i32 22, i32 2", "i32 22, i32 22, i32 0"),
            ("i32 2, i32 1033", "i32 7, i32 1033"),
            ("Handle %31, i32 0", "Handle %31, i32 1"),
            ("Handle %31, i32 0", "Handle %32, i32 0"),
            ("CBufRet.i32 %358, 0", "CBufRet.i32 %358, 2"),
            ("and i32 %359, 255", "and i32 %359, 127"),
            ("lshr i32 %388, 8", "lshr i32 %388, 16"),
            ("lshr i32 %644, 16", "lshr i32 %644, 8"),
            ("lshr i32 %644, 16", "lshr i32 %388, 16"),
            ("i32 %390, 1520", "i32 %390, 1516"),
            ("i32 %646, 32", "i32 %390, 32"),
            ("i32 %646, 48", "i32 %646, 52"),
            ("Handle %647, i32 %677", "Handle %392, i32 %677"),
            ("i8 15, i32 4", "i8 7, i32 4"),
            ("Handle %130, %dx.types.Handle %131", "Handle %130, %dx.types.Handle %485"),
            ("storeOutput.f32(i32 5", "storeOutput.f32(i32 4"),
            ("ret void", "%1500 = add i32 %646, 4\n  ret void"),
            ("!49 = !{i32 1}", "!49 = !{i32 0}"),
        ]:
            with self.subTest(old=old):
                self.assertIn(old, text)
                with self.assertRaises(ValueError):
                    bundle.audit_ir(text.replace(old, new, 1))
        # Do not erase otherwise-correct arithmetic before validating
        # that it dominates the raw use.
        shift = "  %360 = and i32 %359, 255\n"
        self.assertIn(shift, text)
        moved = text.replace(shift, "").replace("  %363 =", shift + "  %363 =")
        with self.assertRaisesRegex(ValueError, "does not dominate"):
            bundle.audit_ir(moved)


if __name__ == "__main__":
    unittest.main()
