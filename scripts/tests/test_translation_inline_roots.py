"""Synthetic SDK listings. No private files, DXC or device needed."""
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_inline_roots as inline


MS = inline.Image(8, 4, 0x3f)
PS = inline.Image(8, 2, 0x1f)
MOVES = {1: 4, 2: 9, 3: 5, 4: 8}
KEY = "0" * 16 + "+" + "1" * 16
CLAIMS = [
    f"inline-pair {KEY} widths=8,8 packed=12",
    f"inline-stage {KEY} ms mask=000000000000003f zero=4 moves=0:0,1:1,2:2,3:3,4:7,5:6",
    f"inline-stage {KEY} ps mask=000000000000001f zero=2 moves=1:4,2:9,3:5,4:8",
]
LOG = "\n".join([
    "running 1 test", *CLAIMS, "inline-total checked=1 accepted=1",
    "test emit::bitcode::fixture::archived_inline_pairs ... ok",
    "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 11 filtered out; finished in 0.01s",
])


# The bootstrap and a dynamic read share the old row. The last extract
# occurs after a conditional branch. The old b0 array also occurs in LDS.
BEFORE = """;   [32 x i8] (type annotation not present)
; cbuffer NA NA CB0 cb0 1
%UserData = type { [8 x i32] }
@lds = external addrspace(3) global [8 x i32], align 4
define void @main() {
  %1 = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 0, i32 0, i32 0, i8 2 }, i32 0, i1 false)
  %2 = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %1, %dx.types.ResourceProperties { i32 13, i32 32 })
  %3 = call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %2, i32 0)
  %4 = extractvalue %dx.types.CBufRet.i32 %3, 2
  %5 = add i32 1, %4
  %6 = call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %2, i32 %5)
  %7 = extractvalue %dx.types.CBufRet.i32 %6, 0
  %8 = call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %2, i32 %4)
  %9 = extractvalue %dx.types.CBufRet.i32 %8, 3
  %10 = add i32 %7, %9
  %11 = icmp eq i32 %10, 0
  br i1 %11, label %12, label %14
; <label>:12                          ; preds = %0
  %13 = extractvalue %dx.types.CBufRet.i32 %8, 1
  br label %14
; <label>:14                          ; preds = %12, %0
  %15 = phi i32 [ %13, %12 ], [ %10, %0 ]
  call void @consume(i32 %15)
  ret void
}
!9 = !{i32 0, %UserData* undef, !"", i32 0, i32 0, i32 1, i32 32, null}
!10 = !{!"ps", i32 6, i32 6}
"""
AFTER = """;   [48 x i8] (type annotation not present)
; cbuffer NA NA CB0 cb0 1
%UserData = type { [12 x i32] }
@lds = external addrspace(3) global [8 x i32], align 4
define void @main() {
  %1 = call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, %dx.types.ResBind { i32 0, i32 0, i32 0, i8 2 }, i32 0, i1 false)
  %2 = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %1, %dx.types.ResourceProperties { i32 13, i32 48 })
  %3 = call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %2, i32 2)
  %4 = extractvalue %dx.types.CBufRet.i32 %3, 1
  %5 = add i32 2, %4
  %6 = call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %2, i32 %5)
  %7 = extractvalue %dx.types.CBufRet.i32 %6, 0
  %8 = add i32 1, %4
  %9 = call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %2, i32 %8)
  %10 = extractvalue %dx.types.CBufRet.i32 %9, 1
  %11 = add i32 %7, %10
  %12 = icmp eq i32 %11, 0
  br i1 %12, label %13, label %15
; <label>:13                          ; preds = %0
  %14 = extractvalue %dx.types.CBufRet.i32 %9, 0
  br label %15
; <label>:15                          ; preds = %13, %0
  %16 = phi i32 [ %14, %13 ], [ %11, %0 ]
  call void @consume(i32 %16)
  ret void
}
!9 = !{i32 0, %UserData* undef, !"", i32 0, i32 0, i32 1, i32 48, null}
!10 = !{!"ps", i32 6, i32 6}
"""


class InlineAudit(unittest.TestCase):
    def test_relative_address_preserves_the_exact_original_instruction_count(self):
        ps = inline.Program(BEFORE, PS)
        width, moves = inline.derive([MS, PS], [set(range(6)), ps.words])
        relative, bias = inline.relative_layout([MS, PS], moves, width)
        self.assertEqual(bias, [0, 1])
        self.assertEqual(relative[1], MOVES)
        listing = BEFORE.replace("[32 x i8]", "[48 x i8]").replace(
            "%UserData = type { [8 x i32]", "%UserData = type { [12 x i32]").replace(
            "i32 32", "i32 48").replace("%2, i32 0)", "%2, i32 2)").replace(
            "%3, 2", "%3, 1").replace("%8, 3", "%8, 1").replace("%8, 1\n  br label", "%8, 0\n  br label")
        totals = inline.compare(ps, listing, MOVES, 12, 1)
        self.assertEqual(totals["added_row_adds"], 0)
        self.assertEqual(totals["before_ssa"], totals["after_ssa"])
        for bad in (0, 2, 3, -1):
            with self.assertRaises(ValueError):
                inline.compare(ps, listing, MOVES, 12, bad)
        with self.assertRaises(ValueError):
            inline.compare(ps, listing.replace("add i32 1", "add i32 2"), MOVES, 12, 1)

    def test_relative_cycle_cannot_use_an_unsigned_displacement(self):
        with self.assertRaises(ValueError):
            inline.relative_layout([MS, PS], [{0: 0, 5: 4}, {1: 5, 4: 1}], 12)

    def test_derive_without_log(self):
        ps = inline.Program(BEFORE, PS)
        self.assertEqual(ps.words, {1, 2, 3, 4})
        width, (ms, pixel) = inline.derive([MS, PS], [set(range(6)), ps.words])
        self.assertEqual((width, pixel), (12, MOVES))
        self.assertEqual(ms, {0: 0, 1: 1, 2: 2, 3: 3, 4: 7, 5: 6})
        self.assertFalse(set(ms.values()) & set(pixel.values()))
        summary = inline.compare(ps, AFTER, pixel, width)
        self.assertEqual(summary["b0_reads"], 3)
        self.assertEqual(summary["extracts"], 4)
        self.assertEqual(summary["added_row_adds"], 1)
        self.assertEqual(summary["before_ssa"] + 1, summary["after_ssa"])
        identity = inline.compare(ps, BEFORE, {k: k for k in ps.words}, 8)
        self.assertEqual(identity["added_row_adds"], 0)

    def test_bad_width_masks_copies_and_padding(self):
        for values in [(0, 1, 2), (2, 1, 2), (68, 1, 2), (4, 1, 4), (4, 1, 18)]:
            with self.subTest(values=values), self.assertRaises(ValueError):
                inline.Image(*values)
        for demand in [{2}, {1, 4}, {1, 2, 7}]:
            with self.subTest(demand=demand), self.assertRaises(ValueError):
                inline.derive([MS, PS], [set(range(6)), demand])
        ps = inline.Program(BEFORE, PS)
        for patch in [{1: 5}, {1: 3}, {4: 12}, {7: 11}, {1: -1}, {1: 5, 3: 4}]:
            with self.subTest(patch=patch), self.assertRaises(ValueError):
                inline.compare(ps, AFTER, MOVES | patch, 12)
        row = dict(rows=[(0, "Other(266)", 0), (1, "Table", 0)], width=4)
        self.assertEqual(inline.local(row), inline.Image(4, 0, 3))
        for field in [(1, "Other(266)", 0), (0, "Other(266)", 1), (0, "Other(265)", 0)]:
            with self.subTest(field=field), self.assertRaises(ValueError):
                inline.local(dict(rows=[field, row["rows"][1]], width=4))

    def test_fail_ordinary_unknown_b0_dataflow(self):
        for old, new in [
            ("i8 2 }, i32 0", "i8 2 }, i32 1"),
            ("%2, i32 0)", "%2, i32 1)"), ("%3, 2", "%3, 0"),
            ("add i32 1, %4", "or i32 1, %4"), ("add i32 1, %4", "add i32 2, %4"),
            ("%6, 0", "%6, 1"), ("%8, 3", "%8, 2"), ("%8, 3", "%8, 4"),
            ("i32 %4)", "i32 0)"), ("i32 %4)", "i32 %7)"),
            ("@consume(i32 %15)", "@consume(i32 %1)"),
            ("@consume(i32 %15)", "@consume(i32 %2)"),
            ("@consume(i32 %15)", "@consume(i32 %3)"),
            ("@consume(i32 %15)", "@consume(i32 %4)"),
            ("@consume(i32 %15)", "@consume(i32 %5)"),
            ("@consume(i32 %15)", "@consume(i32 %6)"),
            ("@consume(i32 %15)", "@consume(i32 %8)"),
        ]:
            self.assertIn(old, BEFORE)
            with self.subTest(mutation=(old, new)), self.assertRaises(ValueError):
                inline.Program(BEFORE.replace(old, new, 1), PS)

    def test_every_other_data_control_and_abi_change_fails(self):
        ps = inline.Program(BEFORE, PS)
        for old, new in [
            ("[48 x i8]", "[44 x i8]"), ("[12 x i32]", "[8 x i32]"),
            ("i32 13, i32 48", "i32 13, i32 32"), ("i32 48, null", "i32 32, null"),
            ("global [8 x i32]", "global [12 x i32]"), ("CB0 cb0 1", "CB0 cb1 1"),
            ('!"ps"', '!"ms"'), ("%2, i32 2)", "%2, i32 0)"),
            ("%3, 1", "%3, 0"), ("add i32 1, %4", "add i32 1, %7"),
            ("i32 %8)", "i32 1)"), ("%9, 0", "%9, 1"),
            ("add i32 %7, %10", "sub i32 %7, %10"),
            ("label %13, label %15", "label %15, label %13"),
            ("preds = %13", "preds = %12"), ("%14, %13", "%11, %13"),
            ("@consume(i32 %16)", "@consume(i32 %10)"),
            ("ret void", "call void @write()\n  ret void"),
            ("ret void", "%17 = call %dx.types.CBufRet.i32 "
             "@dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %2, i32 %8)\n  ret void"),
        ]:
            self.assertIn(old, AFTER)
            with self.subTest(mutation=(old, new)), self.assertRaises(ValueError):
                inline.compare(ps, AFTER.replace(old, new, 1), MOVES, 12)

    def test_missing_duplicate_and_unchecked_receipts(self):
        inline.receipt(LOG, CLAIMS)
        for old, new in [
            ("packed=12", "packed=16"), ("1:4", "1:5"),
            ("accepted=1", "accepted=0"), ("zero=2", "zero=3"),
            ("running 1 test", "running 2 tests"), ("... ok", "... ignored"),
            (CLAIMS[0], ""), (CLAIMS[2], "\n".join([CLAIMS[2]] * 2)),
            (CLAIMS[1], "inline-declined X"), ("inline-total", "junk inline-total"),
        ]:
            self.assertIn(old, LOG)
            with self.subTest(mutation=(old, new)), self.assertRaises(ValueError):
                inline.receipt(LOG.replace(old, new, 1), CLAIMS)

    def test_expected_members_only(self):
        with TemporaryDirectory() as tmp:
            folder = Path(tmp)
            for tag in ("ms", "ps"):
                for mode in ("base", "packed"):
                    path = folder / f"{KEY.replace('+', '.')}.{tag}.{mode}.dxil"
                    path.write_bytes(b"x")
            inline.inventory(folder, [KEY])
            extra = folder / "surplus"
            extra.write_bytes(b"extra")
            with self.assertRaises(ValueError):
                inline.inventory(folder, [KEY])
            extra.unlink()
            path.unlink()
            with self.assertRaises(ValueError):
                inline.inventory(folder, [KEY])
            path.hardlink_to(next(folder.iterdir()))
            with self.assertRaises(ValueError):
                inline.inventory(folder, [KEY])


if __name__ == "__main__":
    unittest.main()
