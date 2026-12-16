"""Synthetic SDK text only. No compiler, driver, device or private input."""

from pathlib import Path
import re
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_table_audit as audit


def fixture(mode="original", second=8, shared=False, size=48):
    # Entry reads two distinct words. The left branch reads the first
    # again. One ordinary use and one phi-edge use must both be forwarded.
    lines = ["; Mesh Shader", "define void @main() {"]

    def assign(v, op):
        lines.append(f"  %{v} = {op}")

    def handle(v, reg, space, cls, kind, extent):
        assign(v, "call %dx.types.Handle @dx.op.createHandleFromBinding(i32 217, "
               f"%dx.types.ResBind {{ i32 {reg}, i32 {reg}, i32 {space}, i8 {cls} }}, i32 {reg}, i1 false)")
        assign(v + 1, "call %dx.types.Handle @dx.op.annotateHandle(i32 216, "
               f"%dx.types.Handle %{v}, %dx.types.ResourceProperties {{ i32 {kind}, i32 {extent} }})")

    def load(v, source, offset, reuse=None):
        if reuse is None:
            assign(v, f"lshr i32 %{source}, 5")
            assign(v + 1, f"shl i32 %{v}, 2")
        assign(v + 2, f"add i32 %{reuse or v+1}, {offset}")
        assign(v + 3, "call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, "
               f"%dx.types.Handle %11, i32 %{v+2}, i32 undef, i8 1, i32 4)")
        assign(v + 4, f"extractvalue %dx.types.ResRet.i32 %{v+3}, 0")

    handle(1, 0, 0, 2, 13, size)
    assign(3, "call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %2, i32 1)")
    assign(4, "extractvalue %dx.types.CBufRet.i32 %3, 0")
    assign(5, "call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %2, i32 %4)")
    assign(7, "extractvalue %dx.types.CBufRet.i32 %5, 0")
    assign(8, "extractvalue %dx.types.CBufRet.i32 %5, 1")
    assign(9, "extractvalue %dx.types.CBufRet.i32 %5, 1")
    handle(10, 252, 1, 0, 11, 0)
    if mode != "late":
        load(20, 8, 12)
    load(25, 7, 12)
    assign(30, "icmp ne i32 %29, 0")
    lines.extend(("br i1 %30, label %50, label %60", "; <label>:50"))
    if mode != "forward":
        load(31, second, 12, 21 if shared else None)
    first = 35 if mode == "late" else 24
    last = 24 if mode == "forward" else 35
    assign(36, f"xor i32 %{first}, %{last}")
    lines.extend(("call void @consume(i32 %36)", "br label %70", "; <label>:60",
                  "call void @consume(i32 %29)", "br label %70", "; <label>:70"))
    assign(71, f"phi i32 [ %{last}, %50 ], [ %29, %60 ]")
    lines.extend(("call void @consume(i32 %71)", "ret void", "}", "!0 = !{i32 1}"))
    return "\n".join(lines)


class TableAudit(unittest.TestCase):
    def setUp(self):
        self.control = fixture()
        self.trial = fixture("forward")

    def reject(self, before, after):
        with self.assertRaises(ValueError):
            audit.compare(before, after)

    def test_identity_and_dominating_reuse_including_phi_and_renumbering(self):
        identity = audit.compare(self.control, self.control)
        self.assertEqual(identity["removed"], 0)
        self.assertEqual(identity["before"]["dominated_scalar_sites"], 1)
        trial = re.sub(r"%(\d+)", lambda m: "%" + str(int(m[1]) + 100), self.trial)
        trial = re.sub(r"<label>:(\d+)", lambda m: "<label>:" + str(int(m[1]) + 100), trial)
        proof = audit.compare(self.control, trial)
        self.assertEqual((proof["removed"], proof["dead_address_ops"]), (1, 3))
        self.assertEqual(proof["after"]["dominated_scalar_sites"], 0)
        self.assertEqual(proof["replacements"][0]["b0_component"], 1)
        self.assertEqual(proof["replacements"][0]["byte_offset"], 12)
        self.assertEqual(audit.compare(fixture(shared=True, size=32), fixture("forward", size=32))
                         ["dead_address_ops"], 1)

    def test_same_component_requires_same_source_ssa(self):
        self.reject(fixture(second=9), self.trial)
        self.reject(fixture(second=7), self.trial)
        self.reject(self.control.replace("add i32 %32, 12", "add i32 %32, 16"), self.trial)
        self.reject(self.control, self.trial.replace("xor i32 %24, %24", "xor i32 %24, %29"))
        self.reject(self.control, self.trial.replace("[ %24, %50 ]", "[ %29, %50 ]"))

    def test_late_duplicate_dominates_users_but_not_removed_read(self):
        with self.assertRaisesRegex(ValueError, "donor does not dominate"):
            audit.compare(self.control, fixture("late"))

    def test_binding_dynamic_zero_and_address_guards_even_on_both_variants(self):
        for old, new in (("i32 252, i32 252", "i32 251, i32 251"), ("i32 11, i32 0", "i32 12, i32 0"),
                         ("%2, i32 %4)", "%2, i32 0)"), ("i32 %3, 0", "i32 %3, 1"),
                         ("%2, i32 1)", "%2, i32 2)"), ("lshr i32 %8, 5", "lshr i32 %8, 4"),
                         ("shl i32 %20, 2", "shl i32 %20, 3"), ("add i32 %21, 12", "add i32 %21, 13"),
                         ("i8 1, i32 4)", "i8 1, i32 1)"), ("i32 %23, 0", "i32 %23, 4"),
                         ("i32 undef, i8 1", "i32 0, i8 1")):
            with self.subTest(mutation=old):
                self.assertIn(old, self.control)
                self.reject(self.control.replace(old, new), self.trial.replace(old, new))

    def test_reject_effects_scheduling_changes_branch_edits_and_other_deletions(self):
        for old, new in (("call void @consume(i32 %36)", ""), ("@consume(i32 %36)", "@write(i32 %36)"),
                         ("xor i32", "or i32"), ("label %50, label %60", "label %60, label %50"),
                         ("label %60", "label %60, !extra !0"), ("!{i32 1}", "!{i32 0}"),
                         ("[ %29, %60 ]", "[ %29, %50 ]"), ("[ %29, %60 ]", "[ %36, %60 ]"),
                         ("  %9 = extractvalue %dx.types.CBufRet.i32 %5, 1\n", ""),
                         ("  %30 = icmp", "  %40 = add i32 %21, 4\n  %30 = icmp")):
            with self.subTest(mutation=old):
                self.assertIn(old, self.trial)
                self.reject(self.control, self.trial.replace(old, new))
        # The candidate may not move a retained load across a pure instruction.
        moved = self.trial.splitlines()
        pos = next(i for i, x in enumerate(moved) if "%24 =" in x)
        moved[pos], moved[pos + 1] = moved[pos + 1], moved[pos]
        self.reject(self.control, "\n".join(moved))
        self.reject(self.trial, self.control)

    def test_vector_lane_or_raw_status_cannot_replace_an_entire_scalar(self):
        vector = self.control.replace("%33, i32 undef, i8 1", "%33, i32 undef, i8 3")
        self.assertEqual(audit.compare(vector, vector)["before"]["scalar"], 2)
        self.reject(vector, self.trial)
        self.reject(self.control.replace("i32 %34, 0", "i32 %34, 4"), self.trial)
        self.reject(self.control.replace("  %35 =", "call void @status(%dx.types.ResRet.i32 %34)\n  %35 ="),
                    self.trial)


if __name__ == "__main__":
    unittest.main()
