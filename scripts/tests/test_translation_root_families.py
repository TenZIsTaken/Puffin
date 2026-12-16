"""Synthetic VSH5, remapping, alias and budget tests. No device or real assets."""
from dataclasses import replace
import importlib.util
from itertools import permutations
from pathlib import Path
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_root_families as model
from translation_root_families import INDEX, Param, Stage, layout, promoted, reordered, verify


def pack(*words):
    return struct.pack(f"<{len(words)}I", *words)


def blob(data):
    return pack(len(data)) + data


class Families(unittest.TestCase):
    def test_mixed_root_references_keep_values_and_prior_alias(self):
        suffix = (Param("ms", "table_srv", 7, 10, True), Param("ms", "table_sampler", 3, 2))
        ms = Stage("ms", 12, ((1,) * 10,), (129, 1), (255, 252, 3, 130), (254, 2), suffix)
        ps = Stage("ps", 8, (), (128,), (252, 255, 129, 5))
        before = layout([ms, ps], False)
        after = reordered(before)
        verify(before, after)
        self.assertEqual([p.reg for p in after.params],
                         [0, 1, 129, 3, 130, 252, 255, 2, 254, 7, 3, 0, 128, 5, 129, 252])
        self.assertEqual(after.visits, (0, 2, 1, 6, 5, 3, 4, 8, 7, 9, 10, 11, 12, 15, 6, 14, 13))
        self.assertEqual(after.params[6], Param("all", "srv", 255))
        self.assertEqual(after.params[5], Param("ms", "root_table_srv", 252))
        self.assertEqual(after.params[7], Param("ms", "root_table_uav", 2))
        self.assertEqual(after.params[9:11], suffix)
        self.assertEqual(reordered(after), after)
        self.assertEqual(sum(p.cost() for p in after.params), sum(p.cost() for p in before.params))

    def test_all_orders_including_tabled_system_and_promoted_registers(self):
        families = set()
        for slots in permutations((3, 128, 252, 253, 255)):
            for second in ((255, 253, 1), (1, 253, 255)):
                original = layout([Stage("ms", 4, srv=slots), Stage("ps", 4, srv=second)], False)
                target = reordered(original)
                verify(original, target)
                families.add(target.key())
        self.assertEqual(len(families), 1)

    def test_principal_model_and_unconstrained_width_projection_stay_distinct(self):
        a = Stage("vs", 8, srv=(252, 255, 3))
        b = replace(a, srv=(3, 252, 255))
        c = replace(a, width=12)
        d = replace(a, samplers=((0, 0, 0, 0, 0, 0x80000000, 0, 0, 0, 0),))
        e = replace(a, samplers=((0,) * 10,))
        report = model.summarize([(False, [s]) for s in (a, b, b, c, d, e)] + [(True, [a])])
        groups = report["layouts"]
        self.assertEqual(groups["original"]["layouts"], 6)
        self.assertEqual(groups["stage_groups"]["layouts"], 5)
        self.assertEqual(groups["stage_groups"]["unordered_pairs"], 3)
        self.assertEqual(groups["stage_groups"]["rows_in_merged_layouts"], 3)
        self.assertEqual(groups["global_order_ignore_width"]["layouts"], 4)
        self.assertEqual(groups["global_order_ignore_width"]["unordered_pairs"], 6)
        self.assertEqual(report["reordered"], 5)

    def test_overbudget_and_duplicate_layouts(self):
        self.assertEqual(layout([Stage("ms", 64)], False).params[0].cost(), 64)
        for bad in ([Stage("vs", 64, srv=(252,))], [Stage("vs", 3)],
                    [Stage("vs", 0, srv=(5, 5))], [Stage("ps", 4)]):
            with self.assertRaises(ValueError):
                layout(bad, False)
        with self.assertRaisesRegex(ValueError, "envelope"):
            model.summarize([(False, [Stage("ms", 40), Stage("ps", 24)]),
                             (False, [Stage("ms", 24), Stage("ps", 40)])])

    def test_stale_duplicate_dropped_or_remapped_reference(self):
        source = layout([Stage("vs", 4, cbv=(2, 1), srv=(255, 3)),
                         Stage("ps", 8, srv=(4, 255))], True)
        correct = reordered(source)
        bad_alias = correct.visits[:-1] + (correct.visits[-2],)
        crossed = list(correct.params)
        crossed[2], crossed[3] = crossed[3], crossed[2]
        for wrong in [source, replace(correct, flags=("vs", True, False)),
                      replace(correct, samplers=(("vs", ((0,) * 10,)),)),
                      replace(correct, visits=source.visits), replace(correct, visits=bad_alias),
                      replace(correct, visits=correct.visits[:-1]),
                      replace(correct, params=tuple(crossed)),
                      replace(correct, params=(Param("vs", "constants", 0, 8),) + correct.params[1:])]:
            with self.assertRaises(ValueError):
                verify(source, wrong)

    def test_logical_bundle_indexed_suffix_and_physical_table_ranges(self):
        rows = ((0, 0, 0, 0),)
        table = ((0, 0, 5, 11), (1, 0, 4, 2), (3, 1, 3, 7), (6, 2, 1, 10))
        views = ((1, 0, 4, 7), (4, 3, 6, 11))
        samplers = ((0, 1, 3, 8),)
        word = (1, 0, INDEX, (1 << 9) | 256 | 1)
        self.assertEqual(promoted("ms", rows + (word,), table, 2, samplers, views), (
            Param("ms", "table_srv", 0, 1, True),
            Param("ms", "table_srv", 3, 4, True),
            Param("ms", "table_sampler", 0, 8),
            Param("ms", "table_uav", 1, 4, True)))
        indexed = rows + tuple((i+1, slot, INDEX, reg) for i, (reg, slot, _, _) in enumerate(table))
        self.assertEqual(promoted("ms", indexed, table, 2, (), ()), ())
        for words in (rows + ((1, 1, INDEX, word[-1]),), rows + (word,) + rows,
                      rows + ((1, 0, INDEX, 1),), rows + ((1, 0, INDEX, 256 | (3 << 9)),)):
            with self.assertRaises(ValueError):
                promoted("ms", words, table, 2, (), ())

    def test_input_layout_and_absent_parameters(self):
        self.assertFalse(model.inputs(pack(12, 4, 0)))
        self.assertTrue(model.inputs(pack(12, 4, 1)))
        with self.assertRaises(ValueError):
            model.inputs(pack(12, 3, 1))
        before = layout([Stage("vs", 0)], False)
        verify(before, reordered(before))
        self.assertEqual(before.params, ())

    @unittest.skipUnless(importlib.util.find_spec("blake3"), "requires Python blake3")
    def test_cache_and_sampler_bit_identity(self):
        key = model.cache_key(b"synthetic", False)
        self.assertNotEqual(key, model.cache_key(b"synthetic", True))
        sample = (1, 2, 3, 4, 0x80000000, 6, 7, 8, 9, 10)
        data = (b"VSH5" + pack(6) + blob(b"DXBC") + pack(1, 5, 0, 0, 0)
                + pack(0, 1, *sample) + blob(bytes([129, 128])) + blob(bytes([252, 3])) + blob(b"")
                + pack(0, 0, 0, 0, 0, 0, 0, 0, 0)
                + pack(1, 0, 0, 22, 11, 0, 0, 0, 0, 0))
        full = data + model.b3(key + data).digest()
        result = model.decode(full, key)
        self.assertEqual(result, Stage("ms", 8, (sample,), (129, 128), (252, 3), (),
                                       (Param("ms", "table_srv", 0, 1, True),)))
        with self.assertRaises(ValueError):
            model.decode(full, bytes(32))
        with self.assertRaises(ValueError):
            model.decode(full[:-1] + bytes([full[-1] ^ 1]), key)


if __name__ == "__main__":
    unittest.main()
