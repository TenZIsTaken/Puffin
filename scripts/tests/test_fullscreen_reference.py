"""CPU-only checks for the native fullscreen binding reference."""

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import fullscreen_reference as ref


class FullscreenBindings(unittest.TestCase):
    def setUp(self):
        self.source = ref.SHADER.read_text(encoding="utf-8")
        self.native, self.bindings = ref.reference(self.source)
        self.data = [0] * 12
        self.data[8:10] = [32 * 100, 32 * 200]
        self.words = {i: 1000 + i for i in range(100, 250)}
        self.shifts = {1104: 4, 1106: 12, 1203: 8}

    def test_all_views_rebound_once(self):
        self.assertEqual(len(self.bindings), 26)
        self.assertEqual(len({(v["table"], v["offset"]) for v in self.bindings}), 26)
        self.assertNotIn("ResourceDescriptorHeap", self.native)
        self.assertNotIn("raw_shift", self.native)
        self.assertEqual(self.native.count("register(s"), 3)
        self.assertEqual(self.native.count("register(b"), 3)
        self.assertEqual(self.native.count("register(t"), 23)
        self.assertEqual(self.native.count("Texture3D<float4> fixed"), 5)
        for name in (".Sample(", ".SampleLevel(", "if (", "[branch]"):
            self.assertEqual(self.source.count(name), self.native.count(name))
        self.assertIn("uint4(displayRows[2].w, displayRows[3].xyz)", self.native)
        self.assertIn("asfloat(mainRows[62].zw)", self.native)
        self.assertIn("asfloat(mainRows[67].yz)", self.native)

    def test_shader_revision_requires_audit(self):
        with self.assertRaises(ValueError):
            ref.reference(self.source.replace("tabB, 128u", "tabB, 160u"))

    def test_raw_shift_and_inline_heap_constants(self):
        self.words[242] = 0x8000001f
        resolved = {v["register"]: v for v in ref.resolve_slots(self.data, self.words, self.shifts)}
        self.assertEqual((resolved["b0"]["slot"], resolved["b0"]["byte_offset"]), (606783, 496))
        self.assertEqual(resolved["b0"]["padded_bytes"], 1360)
        self.assertEqual((resolved["b1"]["slot"], resolved["b1"]["byte_offset"]), (1241, 0))
        self.assertEqual([resolved[f"t{i}"]["byte_offset"] for i in range(3)], [4, 12, 8])
        self.assertEqual(resolved["t6"]["table_index"], 121)
        self.assertEqual(resolved["t6"]["kind"], "Texture2DArray<float4>")

    def test_bad_bindings(self):
        for data, words, shifts in (
            (self.data[:10], self.words, self.shifts),
            (self.data, {}, self.shifts),
            (self.data, self.words, {}),
            (self.data, self.words, {**self.shifts, 1104: 3}),
            (self.data, self.words, {**self.shifts, 1106: 0xfffffffc}),
            (self.data, {**self.words, 242: 0x87ffffff}, self.shifts),
            (self.data, {**self.words, 242: 999999}, self.shifts),
            (self.data, {**self.words, 121: 0x80000000}, self.shifts),
        ):
            with self.assertRaises(ValueError):
                ref.resolve_slots(data, words, shifts)
        for base in (1, 0xffffffe0):
            self.data[8] = base
            with self.assertRaises(ValueError):
                ref.resolve_slots(self.data, self.words, self.shifts)
