"""Synthetic checks of the bounded CPU mesh model. No SDK or recorded shader needed."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_mesh_exports as model


class MeshExports(unittest.TestCase):
    def setUp(self):
        self.data = model.pack([(3, 1)])
        self.group = model.Group(self.data, 0, 1)

    def step(self, op, *args, lane=0):
        return self.group.step(lane, (0, 1), op, args)

    def test_defined_integer_semantics_and_exact_payload_bits(self):
        self.assertEqual(model.literal("-1"), 0xffffffff)
        self.assertEqual(model.literal("float -0.000000e+00"), 1 << 31)
        self.assertEqual(model.literal("0x3FF0000000000000"), 0x3f800000)
        self.assertEqual(self.step("icmp.slt", 0xffffffff, 0), 1)
        self.assertEqual(self.step("icmp.ult", 0xffffffff, 0), 0)
        self.assertEqual(self.step("add", 0xffffffff, 1), 0)
        self.assertEqual(self.step("lshr", 0x80000000, 31), 1)
        self.assertEqual(self.step("bitcast", 0x7fa00001), 0x7fa00001)
        self.assertEqual(self.step(49, 0xffffffff, 3, 3), 0)
        self.assertEqual(self.step(51, 4, 7, 15 << 7), 0xffffffff)
        self.assertEqual(self.step(52, 4, 7, 15 << 7), 15)
        self.assertEqual(self.step(130, model.bits(0.5)), 0x3800)
        self.assertEqual(self.step(131, 0xdead3800), model.bits(0.5))
        self.assertEqual(self.step(46, model.bits(2.), model.bits(3.), model.bits(1.)), model.bits(7.))
        for args in [("shl", 1, 32), (52, 8, 26, 0), ("extractvalue", (1, 2), 2),
                     ("select", 2, 1, 0), ("fptoui", model.bits(-5.))]:
            with self.assertRaises(ValueError):
                self.step(*args)

    def test_descriptor_shape_bounds_and_unknown_resource(self):
        self.assertEqual(self.step(217, 252, 252, 1, 0, 252, 0), model.TABLE)
        self.assertEqual(self.step(216, 1, 10, 1033), 1)
        self.assertEqual(self.step(139, model.TABLE, 508, None, 1, 4), (3,))
        self.assertEqual(self.step(68, 1, 0, None), (0,) * 4)
        for args in [(217, 3, 4, 1, 0, 3, 0), (218, 11, 0, 0), (216, 1, 11, 0),
                     (59, model.USER, 2), (139, model.TABLE, 508, None, 3, 4),
                     (139, model.ROOT, 2, None, 1, 4), (139, model.ROOT, 8, None, 5, 4),
                     (68, 1, 16, None), (66, 10, 0, 4096, *([None] * 5))]:
            with self.assertRaises(ValueError):
                self.step(*args)
        self.step(218, 2, 0, 0)
        with self.assertRaises(ValueError):
            self.step(218, 3, 0, 0, lane=1)

    def test_one_writer_complete_barrier_and_unique_wave_value(self):
        for args in [(80, 9), ("store", 3, -1), ("getelementptr", 1), ("load", 0)]:
            with self.assertRaises(ValueError):
                self.step(*args)
        with self.assertRaises(ValueError):
            self.step("store", 5, 0, lane=32)
        self.step("store", 0x7fa20000, 0)
        with self.assertRaises(ValueError):
            self.step("store", 3, 0)
        with self.assertRaises(ValueError):
            self.step(80, 8)
        for lane in range(127):
            self.step(80, 9, lane=lane)
        with self.assertRaises(ValueError):
            self.step("load", 0)
        self.step(80, 9, lane=127)
        for lane in range(128):
            self.assertEqual(self.step("load", 0, lane=lane), 0x7fa20000)
        self.assertEqual(self.step(118, 5, lane=4), 5)
        self.assertEqual(self.step(118, 7, lane=32), 7)
        with self.assertRaises(ValueError):
            self.step(118, 4, lane=5)

    def test_rejects_backedges_and_divergent_barrier(self):
        start = ("; Mesh Shader\n; NumThreads=(128,1,1)\ndefine void @main() {\n"
                 "%1 = call i32 @dx.op.flattenedThreadIdInGroup.i32(i32 96)\n"
                 "%2 = icmp eq i32 %1, 0\nbr i1 %2, label %3, label %4\n; <label>:3\n")
        end = "\n; <label>:4\nret void\n}"
        with self.assertRaisesRegex(ValueError, "forward-only"):
            model.Program(start + "br label %3" + end, 1)
        shader = model.Program(start + "call void @dx.op.barrier(i32 80, i32 9)\nbr label %4" + end, 1)
        with self.assertRaisesRegex(ValueError, "divergent"):
            shader.run(self.data, 0)

    def test_output_validation_includes_destination_and_missing_components(self):
        group = model.Group(self.data, 0, 0)
        for lane in range(128):
            group.step(lane, (0, 0), 168, (3, 1))
        group.step(0, (0, 1), 169, (0, 0, 1, 2))
        for lane, (x, y) in enumerate([(-0.71875, -0.71875), (0.765625, -0.71875), (-0.015625, 0.765625)]):
            for row, width in enumerate((4, 4, 2, 1, 3, 4, 3, 4)):
                for col in range(width):
                    bits = model.bits((x, y, 0.5, 1.)[col]) if row == 0 else 0
                    group.step(lane, (0, 2), 171, (row, 0, col, bits, lane))
        group.check((3, 1))
        self.assertEqual(model.geometry(group, self.data), 1)
        group.exports[169, 0] = (0, 0, 2, 1)
        with self.assertRaisesRegex(ValueError, "triangle indices"):
            model.geometry(group, self.data)
        group.exports[169, 0] = (1, 0, 1, 2)
        with self.assertRaisesRegex(ValueError, "index"):
            group.check((3, 1))
        group.exports[169, 0] = (0, 0, 1, 2)
        group.exports[171, 0, 0, 0, 0] = (0, 0, 0, 1, 0)
        with self.assertRaisesRegex(ValueError, "coordinate bits"):
            model.geometry(group, self.data)
        del group.exports[171, 1, 7, 0, 2]
        with self.assertRaisesRegex(ValueError, "incomplete"):
            group.check((3, 1))


if __name__ == "__main__":
    unittest.main()
