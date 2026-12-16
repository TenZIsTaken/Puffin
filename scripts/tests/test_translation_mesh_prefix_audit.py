"""Mutation tests on synthetic SDK text. No device, compiler or private files."""
from pathlib import Path
import re
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_mesh_prefix_audit as audit


def fixture(shared):
    head = ["; Mesh Shader", "; NumThreads=(128,1,1)", "; Resource Bindings:"]
    tail = ["!0 = !{i32 42}"]
    if shared:
        head.append("@lds = external addrspace(3) global [3 x i32], align 4")
        tail = ["; Function Attrs: noduplicate nounwind",
                "declare void @dx.op.barrier(i32, i32) #3",
                "attributes #3 = { noduplicate nounwind }"] + tail
    rows = head + ["define void @main() {", "%1 = " + audit.FLAT]
    if shared:
        rows += ["%90 = icmp eq i32 %1, 0", "br i1 %90, label %100, label %200", "; <label>:100"]
    rows += [
        "%2 = call i32 @dx.op.groupId.i32(i32 94, i32 0)",
        "%3 = call %dx.types.Handle @dx.op.createHandleFromHeap(i32 218, i32 %2, i1 false, i1 false)",
        "%4 = call %dx.types.Handle @dx.op.annotateHandle(i32 216, %dx.types.Handle %3, "
        "%dx.types.ResourceProperties { i32 11, i32 0 })",
        "%5 = shl i32 %2, 2",
    ]
    for i in range(6, 14, 2):
        rows += [f"%{i} = call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, "
                 f"%dx.types.Handle %4, i32 %{i - 1}, i32 undef, i8 1, i32 4)",
                 f"%{i + 1} = extractvalue %dx.types.ResRet.i32 %{i}, 0"]
    for i in range(14, 57):
        rows.append(f"%{i} = add i32 %{i - 1}, {i}")
    rows += [
        "%57 = call %dx.types.ResRet.f32 @dx.op.rawBufferLoad.f32(i32 139, "
        "%dx.types.Handle %4, i32 %56, i32 undef, i8 3, i32 4)",
        "%58 = extractvalue %dx.types.ResRet.f32 %57, 1",
        "%59 = icmp ne i32 %56, 0",
    ]
    number, x, flag, edge = (56, 58, 59, 0)
    if shared:
        gep = "getelementptr [3 x i32], [3 x i32] addrspace(3)* @lds, i32 0, i32 "
        ptr = "i32 addrspace(3)* "
        rows += [
            "%101 = " + gep + "0", "store i32 %56, " + ptr + "%101, align 4",
            "%102 = bitcast float %58 to i32",
            "%103 = " + gep + "1", "store i32 %102, " + ptr + "%103, align 4",
            "%104 = zext i1 %59 to i32",
            "%105 = " + gep + "2", "store i32 %104, " + ptr + "%105, align 4",
            "br label %200", "; <label>:200", audit.BARRIER,
            "%201 = " + gep + "0", "%202 = load i32, " + ptr + "%201, align 4",
            "%203 = " + gep + "1", "%204 = load i32, " + ptr + "%203, align 4",
            "%205 = bitcast i32 %204 to float",
            "%206 = " + gep + "2", "%207 = load i32, " + ptr + "%206, align 4",
            "%208 = trunc i32 %207 to i1",
        ]
        number, x, flag, edge = (202, 205, 208, 200)
    rows += [
        f"%60 = add i32 %1, %{number}",
        f"br i1 %{flag}, label %400, label %300",
        "; <label>:300",
        "%301 = call i32 @dx.op.waveReadLaneFirst.i32(i32 118, i32 %60)",
        "br label %400",
        "; <label>:400",
        f"%401 = phi i32 [ %{number}, %{edge} ], [ %301, %300 ]",
        "call void @dx.op.setMeshOutputCounts(i32 168, i32 128, i32 0)",
        f"call void @dx.op.storeVertexOutput.f32(i32 171, i32 0, i32 0, i8 0, float %{x}, i32 %1)",
        "call void @dx.op.storeVertexOutput.i32(i32 171, i32 1, i32 0, i8 0, i32 %401, i32 %1)",
        "ret void",
        "}",
    ]
    return "\n".join(rows + tail)


def container(shared, output=b"out"):
    psv = bytearray(52)
    struct.pack_into("<II", psv, 0, 48, shared)
    psv[28] = 13
    struct.pack_into("<III", psv, 40, 128, 1, 1)
    body, offsets = bytearray(), []
    for name, value in [(b"SFI0", b"s"), (b"ISG1", b"i"), (b"OSG1", output), (b"PSG1", b"p"),
                        (b"PSV0", bytes(psv)), (b"HASH", bytes(20)), (b"DXIL", b"module")]:
        offsets.append(60 + len(body))
        body.extend(struct.pack("<4sI", name, len(value)) + value)
    return b"DXBC" + bytes(16) + struct.pack("<10I", 1, 60 + len(body), 7, *offsets) + body


class PrefixAudit(unittest.TestCase):
    def setUp(self):
        self.control, self.trial = fixture(False), fixture(True)

    def reject(self, *edits, both=False):
        for original, change in edits:
            with self.subTest(change=change):
                self.assertIn(original, self.trial)
                if both:
                    self.assertIn(original, self.control)
                old = self.control.replace(original, change) if both else self.control
                with self.assertRaises(ValueError):
                    audit.compare(old, self.trial.replace(original, change))

    def test_renumbering_and_edge_repair(self):
        renamed = re.sub(r"(%|<label>:)(\d+)", lambda m: m[1] + str(int(m[2]) + 1000), self.trial)
        result = audit.compare(self.control, renamed)
        self.assertEqual((result["leader_definitions"], result["leader_raw_reads"]), (58, 5))
        self.assertEqual(result["transfer_types"], ["i32", "float", "i1"])
        self.assertEqual((result["shared_bytes"], result["lane_definitions"]), (12, 1))
        self.assertEqual(result["after"]["blocks"], result["before"]["blocks"] + 2)

    def test_identical_violations_in_both_modules(self):
        self.reject(("218, i32 %2", "218, i32 %1"), ("i1 false)", "i1 true)"),
                    ("%4, i32 %5,", "%4, i32 %1,"),
                    ("i32 undef, i8 1,", "i32 0, i8 1,"),
                    ("%57, 1", "%57, 2"), ("%57, 1", "%57, 4"),
                    ("i32 11, i32 0", "i32 4107, i32 0"),
                    ("shl i32 %2, 2", "shl i32 %2, 32"),
                    ("add i32 %13, 14", "add i32 %13, undef"),
                    ("add i32 %13, 14", "call i32 @dx.op.waveReadLaneFirst.i32(i32 118, i32 %1)"),
                    ("ret void", "call void @dx.op.barrier(i32 80, i32 9)\nret void"),
                    ("ret void", "call void @dx.op.rawBufferStore.i32(i32 140, i32 0)\nret void"),
                    ("; NumThreads=(128,1,1)", "; NumThreads=(64,1,1)"), both=True)

    def test_unique_leader_join_and_barrier(self):
        self.reject(("icmp eq i32 %1, 0", "icmp eq i32 %1, 1"),
                    ("br i1 %90, label %100, label %200", "br i1 %90, label %200, label %100"),
                    ("br label %200", "br label %300"),
                    ("i32 80, i32 9", "i32 80, i32 8"),
                    (audit.BARRIER, audit.BARRIER + "\n" + audit.BARRIER),
                    (audit.BARRIER, ""), ("noduplicate nounwind", "nounwind"),
                    ("[3 x i32], align 4", "[2 x i32], align 4"),
                    ("!0 = !{i32 42}", "!0 = !{i32 43}"))

    def test_slot_aliases_and_lossy_encodings(self):
        self.reject(("i32 0, i32 1\nstore", "i32 0, i32 0\nstore"),
                    ("i32 0, i32 2\n%207", "i32 0, i32 3\n%207"),
                    ("store i32 %102,", "store i32 %56,"),
                    ("* %103, align 4", "* %101, align 4"),
                    ("* %203, align 4", "* %201, align 4"),
                    ("bitcast i32 %204", "bitcast i32 %202"),
                    ("bitcast float %58", "fptoui float %58"),
                    ("zext i1 %59", "sext i1 %59"),
                    ("trunc i32 %207", "trunc i32 %204"))

    def test_all_operands_branches_and_phi_edges_are_bound(self):
        self.reject(("add i32 %13, 14", "add i32 %13, 15"),
                    ("add i32 %1, %202", "add i32 %1, %56"),
                    ("add i32 %1, %202", "add i32 %1, %204"),
                    ("[ %202, %200 ]", "[ %202, %0 ]"),
                    ("[ %202, %200 ]", "[ %204, %200 ]"),
                    ("label %400, label %300", "label %300, label %400"),
                    ("i32 118, i32 %60", "i32 118, i32 %202"),
                    ("i32 168, i32 128", "i32 168, i32 64"),
                    ("float %205, i32 %1", "float %205, i32 %60"),
                    ("ret void", "call void @forbidden()\nret void"))

    def test_normalized_binary_interface_masks_only_shared_bytes(self):
        self.assertEqual(audit.interface(container(0), 0), audit.interface(container(12), 12))
        self.assertNotEqual(audit.interface(container(0), 0), audit.interface(container(12, b"new"), 12))
        with self.assertRaises(ValueError):
            audit.interface(container(8), 12)
        for body in (container(0)[:-1], container(0) + b"x",
                     container(0).replace(b"PSV0", b"PSG1"),
                     container(0).replace(struct.pack("<III", 128, 1, 1), struct.pack("<III", 64, 1, 1))):
            with self.assertRaises(ValueError):
                audit.interface(body, 0)


if __name__ == "__main__":
    unittest.main()
