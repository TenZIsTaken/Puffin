"""Device-free, synthetic branch and SSA mutations. No private shader required."""

from pathlib import Path
import re
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_twin_filter as audit


def fixture(compact):
    """Make two small listings independently of the verifier's projection.

    Each filter chooses a nested path. Its texture and buffer operations are
    synthetic parser inputs, not a shader to compile or dispatch.
    """
    rows = {b: [] for b in range(15)}
    for i in range(101, 105):
        rows[0].append(f"%{i} = fadd float 0.000000e+00, {i-100}.000000e+00")
    rows[0] += ["%110 = call %dx.types.Handle @external()",
                "%111 = call %dx.types.Handle @sampler()",
                "%112 = bitcast float %101 to i32",
                "%105 = fcmp olt float %101, %102",
                "%106 = xor i1 %105, true"]
    tests = [f"%{300+i} = fcmp olt float 0.000000e+00, %{101+i}" for i in range(4)] + [
        "%304 = or i1 %301, %300", "%305 = or i1 %302, %304",
        "%306 = or i1 %303, %305", "%307 = xor i1 %306, true"]
    if compact:
        rows[0] += tests + ["%308 = select i1 %106, i1 %307, i1 %106",
                            "br i1 %308, label %11, label %8"]
    else:
        rows[0].append("br i1 %106, label %5, label %1")
        rows[7] = tests + ["br i1 %307, label %11, label %8"]

    def reads(start, kinds):
        patterns = {
            "T": "textureLoad.f32(i32 66, %dx.types.Handle %110, i32 0, i32 %112)",
            "B": "rawBufferLoad.f32(i32 139, %dx.types.Handle %110, i32 %112, i32 undef, i8 1, i32 4)",
            "C": "cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %110, i32 7)",
            "S": "sampleLevel.f32(i32 62, %dx.types.Handle %110, %dx.types.Handle %111, float %101)",
        }
        return [f"%{start+i} = call %ret @dx.op.{patterns[k]}" for i, k in enumerate(kinds)]

    def one(b, base, first):
        leaf = 620 if not first and not compact else 101
        rows[b] = reads(base, "TTTTBC")
        # Schedule two independent arithmetic nodes differently.
        math = [f"%{base+10} = fadd fast float %{leaf}, %102", f"%{base+11} = fmul float %103, %104"]
        rows[b] += (math if first else math[::-1]) + [
            f"%{base+12} = fcmp olt float %{base+10}, %{base+11}",
            f"br i1 %{base+12}, label %{b+2}, label %{b+1}"]
        rows[b+1] = reads(base+20, "BBCCCSSS")
        for n, i in ((b+1, base+30), (b+2, base+40)):
            rows[n] += [
                f"%{i+2} = fadd float %{base+10}, %{base+(11 if n == b+1 else 10)}",
                f"%{i+3} = bitcast float %{i+2} to i32",
            ]
            if first:
                rows[n] += [f"%{i+4} = bitcast float %103 to i32",
                            f"%{i+5} = bitcast float %104 to i32"]
            rows[n].append("br label %4" if first else "br label %13")

    one(8, 400, False)
    if not compact:
        one(1, 200, True)
        rows[4] = ["%600 = phi float [ %242, %3 ], [ %232, %2 ]"]
        rows[4] += [f"%{601+i} = phi i32 [ %243, %3 ], [ %233, %2 ]" for i in range(9)]
        rows[4] += [f"%{610+i} = bitcast float %103 to i32" for i in range(4)]
        rows[4].append("br label %6")
        rows[5] = ["br label %6"]
        rows[6] = ["%620 = phi float [ %101, %5 ], [ %600, %4 ]"]
        rows[6] += [f"%{620+i} = phi i32 [ %112, %5 ], [ %{600+i}, %4 ]" for i in range(1, 14)]
        rows[6].append("br i1 %105, label %12, label %7")
        rows[12] = ["br label %13"]
    rows[11] = ["br label %13"]
    edge1 = "" if compact else "[ %620, %12 ], "
    edge2 = "" if compact else "[ %621, %12 ], "
    rows[13] = [
        f"%700 = phi float {edge1}[ 0.000000e+00, %11 ], [ %442, %10 ], [ %432, %9 ]",
        f"%701 = phi i32 {edge2}[ 0, %11 ], [ %443, %10 ], [ %433, %9 ]",
        "br label %14",
    ]
    rows[14] = [
        "call void @dx.op.storeOutput.f32(i32 5, i32 0, i32 0, i8 0, float %700)",
        "call void @dx.op.storeOutput.i32(i32 5, i32 1, i32 0, i8 0, i32 %701)",
        "ret void",
    ]
    text = ["; Pixel Shader", "define void @main() {"]
    for b, block in rows.items():
        if not block:
            continue
        if b:
            preds = [f"%{p}" for p, prev in rows.items() if prev and f"label %{b}" in prev[-1].split(", ")]
            # The first edge of an unconditional jump includes the verb.
            preds += [f"%{p}" for p, prev in rows.items() if prev and prev[-1] == f"br label %{b}"]
            text.append(f"; <label>:{b} ; preds = " + ", ".join(preds))
        text.extend("  " + op for op in block)
    return "\n".join(text + ["}", "!dx.version = !{!0}", ""])


class TwinFilter(unittest.TestCase):
    def setUp(self):
        self.control = fixture(False)
        self.after = fixture(True)

    def change(self, a, b, source=False):
        text = self.control if source else self.after
        self.assertIn(a, text)
        edited = text.replace(a, b, 1)
        with self.assertRaises(ValueError):
            if source:
                audit.compare(edited, self.after)
            else:
                audit.compare(self.control, edited)

    def test_full_paths_and_global_renumbering(self):
        def move(m):
            return m[1] + str(int(m[2]) + 1200)
        after = re.sub(r"(%|<label>:)([1-9]\d*)\b", move, self.after)
        proof = audit.compare(self.control, after)
        self.assertEqual(proof["checked_exit_paths"], 5)
        self.assertEqual(proof["removed_static_reads"], 14)
        self.assertEqual(proof["filter_read_sites_by_path"], {
            "A_nested_true": 6, "A_nested_false": 14, "not_A_and_B_nested_true": 6,
            "not_A_and_B_nested_false": 14, "not_A_and_not_B": 0,
        })
        self.assertEqual(proof["before"]["blocks"] - proof["after"]["blocks"], 8)
        with self.assertRaises(ValueError):
            audit.compare(self.control, self.control)

    def test_no_approximations_in_boolean_guard(self):
        for a, b in [
            ("select i1 %106, i1 %307, i1 %106", "and i1 %106, %307"),
            ("i1 %307, i1 %106", "i1 %307, i1 %105"),
            ("br i1 %308", "br i1 %307"),
            ("label %11, label %8", "label %8, label %11"),
            ("fcmp olt float 0.000000e+00, %104", "fcmp ult float 0.000000e+00, %104"),
            ("%304 = or i1 %301", "%304 = or i1 %302"),
            ("label %10, label %9", "label %9, label %10"),
        ]:
            self.change(a, b)

    def test_hidden_effects_in_deleted_code(self):
        for a, b in [
            ("br label %13\n; <label>:13", "call void @side()\n  br label %13\n; <label>:13"),
            ("%610 = bitcast float %103 to i32", "%610 = call i32 @hidden()"),
            ("br label %6\n; <label>:6", "call void @side()\n  br label %6\n; <label>:6"),
            ("br i1 %105, label %12", "br i1 %106, label %12"),
            ("xor i1 %105, true", "xor i1 %105, false"),
            ("%304 = or i1 %301", "%304 = xor i1 %301"),
        ]:
            self.change(a, b, source=True)
        for illicit in ("waveActiveOp.i32(i32 119", "atomicBinOp.i32(i32 78",
                        "sample.f32(i32 60", "unary.f32(i32 123"):
            edited = self.control.replace("textureLoad.f32(i32 66", illicit)
            with self.assertRaises(ValueError):
                audit.compare(edited, self.after.replace("textureLoad.f32(i32 66", illicit))

    def test_different_inputs_or_results_between_source_copies(self):
        for a, b in [
            ("i32 0, i32 %112", "i32 1, i32 %112"),
            ("i8 1, i32 4", "i8 3, i32 4"),
            ("Handle %111, float %101", "Handle %110, float %101"),
            ("%210 = fadd fast", "%210 = fadd"),
            ("fcmp olt float %210, %211", "fcmp olt float %211, %210"),
            ("[ %242, %3 ]", "[ %210, %3 ]"),
            ("[ %233, %2 ]", "[ %235, %2 ]"),
            ("[ %101, %5 ]", "[ %104, %5 ]"),
        ]:
            self.change(a, b, source=True)

    def test_no_unaccounted_effects_or_surviving_edits(self):
        for a, b in [
            ("ret void", "call void @hidden()\n  ret void"),
            ("ret void", "%900 = call i32 @read()\n  ret void"),
            ("ret void", "ret void\n  call void @hidden()"),
            ("i8 0, float %700", "i8 1, float %700"),
            ("i8 0, i32 %701", "i8 0, i32 %112"),
            ("i32 59, %dx.types.Handle %110", "i32 59, %dx.types.Handle %111"),
            ("[ %442, %10 ]", "[ %410, %10 ]"),
            ("[ %443, %10 ]", "[ %433, %10 ]"),
            ("[ 0, %11 ]", "[ 0, %10 ]"),
            ("fadd fast float %101", "fadd fast float %104"),
            ("!dx.version = !{!0}", "!dx.version = !{!1}"),
            ("; Pixel Shader", "; Pixel Shader\n; new signature"),
            ("; <label>:11 ; preds = %0", "; <label>:11 ; preds = %9"),
        ]:
            self.change(a, b)


if __name__ == "__main__":
    unittest.main()
