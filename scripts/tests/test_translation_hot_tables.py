"""Synthetic controls for the observed raw-prefix proof."""
from dataclasses import replace
from pathlib import Path
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_hot_tables as hot
from test_translation_pixel_projection import ANNOTATE, BIND, CB, HEAP, NO, RAW, Op, mutate, num, vec


def layout(k):
    prefix = [(0, "Table", 0), (1, "Constants", 0)]
    rows = prefix + [(i, "Other(268)", (k << 9) | 256 | i) for i in range(k, 2)]
    return dict(module=str(k), stage="Cs", form="base", root=5+k, width=4, indexed=2-k,
                bundle=2, rows=rows, views=[], cbvs=[], root_srvs=[], root_uavs=[], packed="true",
                table=[(0, 0, 9, 11), (1, 1, 2, 11), (2, 0, 55, 130), (3, 0, 6, 2)])


def program(k):
    ops = [
        Op(0, BIND, (), (num(217), vec(0, 0, 0, 2), num(0), NO), 1),
        Op(0, ANNOTATE, (), (num(216), 1, vec(13, 16)), 2),
        Op(0, CB, (), (num(59), 2, num(0)), 3),
        Op(0, "extract", (1,), (3,), 4),
    ]
    for i in range(2):
        y = 8+4*i
        if i < k:
            ops.append(Op(0, BIND, (), (num(217), vec(i, i, 2, 0), num(i), NO), y))
        else:
            ops.extend([Op(0, "extract", (2+i-k,), (3,), y-1),
                        Op(0, HEAP, (), (num(218), y-1, NO, NO), y)])
        ops.append(Op(0, ANNOTATE, (), (num(216), y, vec(11, 0)), y+1))
    return ops + [
        Op(0, "term", (1,), (), None),
        Op(1, RAW+"i32", (), (num(139), 9, 4, (3, 3, ()), num(3, 2), num(4)), 20),
        Op(1, RAW+"f32", (), (num(139), 13, num(12), (3, 3, ()), num(1, 2), num(4)), 21),
        Op(1, "term", (1, 2), (4,), None),
        Op(2, "term", (), (), None),
    ]


def norm(ops, k):
    return hot.table_tokens(ops, layout(k), layout(0), k)


class HotTableTests(unittest.TestCase):
    def test_prefix_pack_and_retained_bundle(self):
        for k in range(3):
            self.assertEqual(hot.transition(layout(0), layout(k)), k)
        for field, value in [("indexed", 2), ("bundle", 0), ("packed", "false"), ("root", 7),
                             ("width", 8), ("module", "0"), ("table", layout(0)["table"][::-1])]:
            with self.subTest(field=field), self.assertRaises(ValueError):
                hot.transition(layout(0), {**layout(1), field: value})
        for word in (257, 513, 768, 1025):
            with self.subTest(word=word), self.assertRaises(ValueError):
                trial = layout(1)
                trial["rows"][-1] = (1, "Other(268)", word)
                hot.transition(layout(0), trial)

    def test_previously_indexed_bundle_is_still_ineligible(self):
        old = layout(0)
        old.update(root=4, table=old["table"][:2], bundle=2)
        old["rows"][2:] = [(i, "Other(268)", i) for i in range(2)]
        with self.assertRaisesRegex(ValueError, "opened bundle"):
            hot.transition(old, dict(old, indexed=1, root=5, module="1"))
        old = layout(0)
        old["table"][0] = (0, 0, 9, 2)
        with self.assertRaisesRegex(ValueError, "raw SRVs"):
            hot.transition(old, dict(old, indexed=1, root=6, module="1"))

    def test_handle_association_and_call_site_counts(self):
        sites, before = norm(program(0), 0)
        self.assertEqual([s["loop_sites"] for s in sites], [1, 1])
        for k in (1, 2):
            new, after = norm(program(k), k)
            self.assertEqual(new, sites)
            self.assertEqual(hot.ordered_compare(before, after), "same")
        for n, change in [(8, dict(args=(num(217), vec(0, 0, 1, 0), num(0), NO))),
                          (9, dict(args=(num(216), 8, vec(11, 1)))),
                          (11, dict(traits=(3,))), (12, dict(args=(num(218), 11, NO, num(1, 1)))),
                          (20, dict(args=(num(139), 13, 4, (3, 3, ()), num(3, 2), num(4)))),
                          (21, dict(args=(num(139), 13, num(8), (3, 3, ()), num(3, 2), num(4))))]:
            with self.subTest(n=n), self.assertRaises(ValueError):
                _, after = norm(mutate(program(1), n, **change), 1)
                hot.ordered_compare(before, after)

    def test_only_same_block_scalar_motion_allowed(self):
        x = Op(0, "cast", (1,), (num(0),), 5)
        y = Op(0, "binary", (2,), (num(1), num(2)), 6)
        read = Op(0, RAW+"i32", (), (num(1), 5), 7)
        out = Op(0, "store", (), (6,), None)
        self.assertEqual(hot.ordered_compare([x, y, read, out], [x, read, y, out]),
                         "local scalar rescheduling")
        for bad in ([x, y, out, read], [replace(x, block=1), y, read, out],
                    [x, y, replace(read, args=(num(1), 6)), out]):
            with self.assertRaises(ValueError):
                hot.ordered_compare([x, y, read, out], bad)
        phi = Op(1, "phi", (3, 0, 1), (5, 9), 8)
        add = Op(1, "binary", (0,), (8, num(4)), 9)
        with self.assertRaisesRegex(ValueError, "phi"):
            hot.ordered_compare([x, phi, add], [x, replace(phi, args=(9, 5)), add])

    def test_psv_and_device_mode_mutations(self):
        def psv(*resources):
            return (struct.pack("<I", 48) + bytes(48) + struct.pack("<II", len(resources), 24)
                    + b"".join(struct.pack("<6I", *v) for v in resources) + b"tail")
        cb = (2, 0, 0, 0, 13, 0)
        raw = (4, 2, 0, 0, 11, 0)
        self.assertEqual(hot.strip_psv(psv(cb, raw), 1), psv(cb))
        for bad in (psv(cb, raw, raw), psv(cb, (4, 1, 0, 0, 11, 0)), psv(cb, (4, 2, 0, 1, 11, 0))):
            with self.assertRaises(ValueError):
                hot.strip_psv(bad, 1)
        base = b"wave=32\nLARP_INDEXED_SRVS=adaptive\n"
        trial = base + b"LARP_HOT_TABLES=loops\n"
        hot.settings(base, trial)
        for bad in (base, trial.replace(b"32", b"64"), trial + b"LARP_MESH_BIND=singles\n"):
            with self.assertRaises(ValueError):
                hot.settings(base, bad)


if __name__ == "__main__":
    unittest.main()
