"""CPU-only compact grading checks. PUFFIN_FULLSCREEN_COMPACT adds an SDK artifact."""

import os
from pathlib import Path
import re
import struct
import sys
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from native.fullscreen import compact


def container(records):
    """Minimal parser fixture. No executable shader or valid signature."""
    data = struct.pack("<III", 0, len(records), 24)
    data += b"".join(struct.pack("<6I", *r) for r in records)
    body = struct.pack("<4sI", b"PSV0", len(data)) + data
    header = struct.pack("<4s20x4I", b"DXBC", 40 + len(body) + 12, 2, 40, 40 + len(body))
    return header + body + struct.pack("<4sII", b"DXIL", 4, 0)


class CompactGrading(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.source = compact.ref.SHADER.read_text(encoding="utf-8")
        cls.code = compact.variant(cls.source)
        cls.trial, _, _ = compact.variants.variant(cls.source, False)

    def test_capture_order_and_padding(self):
        path = ROOT / "crates/larp-gpu/src/draw/fullscreen_capture.rs"
        body = path.read_text(encoding="utf-8").split("const ENTRIES:", 1)[1].split("];", 1)[0]
        entries = tuple((int(a), int(b)) for a, b in re.findall(r"\((\d+),\s*(\d+)\)", body))
        self.assertEqual(entries, compact.ENTRIES)
        self.assertEqual(len(set(entries)), 26)
        words = [table * 2048 + entry for table, entry in entries]
        # A clamped index is no substitute for the original t253 word.
        words[3:6] = [999999, 1456789, 0xffffffff]
        payload = compact.packed(words)
        self.assertEqual(len(payload), 96)
        self.assertEqual(struct.unpack("<24I", payload), (*words[3:], 0))
        for bad in [words[1:], words + [0], *[[x] + words[1:] for x in [True, -1, 2**32, 1.0]]]:
            with self.assertRaises(ValueError):
                compact.packed(bad)

    def test_shifts_heap_bounds_and_registers(self):
        self.assertEqual(re.findall(r"register\((.*?)\)", self.code), [
            "t253, space1", "s0, space0", "s1, space0", "s2, space0",
            "b128, space1", "b129, space1", "b130, space1", "b131, space1",
        ])
        self.assertIn("uint4 compactSlots[6]", self.code)
        self.assertNotIn("compactSlots[5].w", self.code)
        self.assertNotRegex(self.code, r"t252|tab[AB]|t_tables|UserData|table_word|view_slot")
        self.assertIn("return t_shifts.Load(min(word, SHIFT_MAX_SLOT) << 2u);", self.code)
        self.assertIn("SHIFT_MAX_SLOT = 2097151u", self.code)
        self.assertIn("NULL_VIEW_SLOT = 999999u", self.code)
        self.assertEqual(self.code.count("ResourceDescriptorHeap[min("), 23)
        for word, col in zip(("expWord", "frmWord", "toneWord"), "xyz"):
            self.assertIn(f"uint {word} = compactSlots[0].{col};", self.code)
            self.assertIn(f"raw_shift({word})", self.code)
            self.assertIn(f"ResourceDescriptorHeap[min({word}, NULL_VIEW_SLOT)]", self.code)

    def test_reversing_only_lookup_edits_recovers_entire_grading_body(self):
        body = self.code[self.code.index("float med3("):]
        for i, (table, index) in enumerate(compact.ENTRIES[3:]):
            arg = f"tab{'AB'[table]}, {32 * index}u"
            element = f"compactSlots[{i // 4}].{'xyzw'[i % 4]}"
            actual = element if i < 3 else f"min({element}, NULL_VIEW_SLOT)"
            self.assertEqual(body.count(actual), 1)
            body = body.replace(actual, f"table_word({arg})" if i < 3 else f"view_slot({arg})")
        baseline = self.trial[self.trial.index("float med3("):]
        baseline = baseline.replace("    const uint tabA = ud[2].x;\n", "")
        baseline = baseline.replace("    const uint tabB = ud[2].y;\n", "")
        self.assertEqual(body, baseline)

    def test_source_order_and_preclamp_changes_require_review(self):
        with self.assertRaises(ValueError):
            compact.variant(self.source.replace("tabB, 1216u", "tabB, 128u"))
        with patch.object(compact, "ENTRIES", compact.ENTRIES[::-1]), self.assertRaises(ValueError):
            compact.variant(self.source)
        for old, new in [
            ("raw_shift(expWord)", "raw_shift(min(expWord, NULL_VIEW_SLOT))"),
            ("min(toneWord, NULL_VIEW_SLOT)", "toneWord"),
            ("view_slot(tabB, 1216u)", "view_slot(tabB, 128u)"),
        ]:
            result = (self.trial.replace(old, new), ["128 1 42", "129 1 41", "130 1 40"], [])
            with patch.object(compact.variants, "variant", return_value=result), self.assertRaises(ValueError):
                compact.variant(self.source)

    def test_psv_rejects_missing_extra_duplicate_or_substituted_bindings(self):
        rows = [(2, 1, n, n, 13, 0) for n in range(128, 132)]
        rows += [(1, 0, n, n, 14, 0) for n in range(3)]
        rows += [(4, 1, 253, 253, 11, 0)]
        compact.audit_psv(container(rows))
        for bad in [
            container(rows)[:-1], container(rows[:-1]), container(rows * 2),
            container(rows[:-1] + [rows[0]]), container(rows[:-1] + [(4, 1, 252, 252, 11, 0)]),
            container(rows[:3] + [(2, 0, 0, 0, 13, 0)] + rows[4:]),
            container(rows[:3] + [(2, 0, 131, 131, 13, 0)] + rows[4:]),
            container(rows).replace(b"PSV0", b"DXIL"),
        ]:
            with self.assertRaises(ValueError):
                compact.audit_psv(bad)

    @unittest.skipUnless(os.getenv("PUFFIN_FULLSCREEN_COMPACT"), "optional private SDK scratch output")
    def test_sdk_raw_provenance_and_mutations(self):
        folder = Path(os.environ["PUFFIN_FULLSCREEN_COMPACT"])
        compact.audit_psv((folder / "compact.dxil").read_bytes())
        text = (folder / "compact.asm").read_text(encoding="utf-8")
        proof = compact.audit_ir(text)
        self.assertEqual(proof["heap_lanes"], list(range(23)))
        self.assertEqual(proof["shift_lanes"], [0, 1, 2])
        self.assertEqual(len(proof["raw_lane_offset_mask"]), 6)
        # The exact SDK bytecode is pinned. Change individual operands without
        # touching the counts, including t253 fed by a heap-clamped word.
        for old, new in [
            ("i32 %347, i32 2097151", "i32 %348, i32 2097151"),
            ("i32 %382, i32 2097151", "i32 %347, i32 2097151"),
            ("i32 %661, i32 999999", "i32 %661, i32 2097151"),
            ("CBufRet.i32 %1275, 2", "CBufRet.i32 %1275, 3"),
            ("CBufRet.i32 %108, 3", "CBufRet.i32 %108, 0"),
            ("add i32 %666, 48", "add i32 %666, 52"),
            ("add i32 %390, 1520", "add i32 %355, 1520"),
            ("i8 15, i32 4", "i8 3, i32 4"),
            ("i32 13, i32 96", "i32 13, i32 80"),
            ("i32 2, i32 1033", "i32 7, i32 1033"),
            ("Handle %497, %dx.types.Handle %498", "Handle %497, %dx.types.Handle %113"),
        ]:
            self.assertIn(old, text)
            with self.subTest(mutation=new), self.assertRaises(ValueError):
                compact.audit_ir(text.replace(old, new, 1))
