"""Two promoted roots, real packed shift patterns, one private suffix row."""
from dataclasses import replace
from pathlib import Path
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_pixel_projection as fed
from translation_mesh_link_audit import Op
from translation_pixel_projection import num, BIND, ANNOTATE, HEAP, CB, RAW, MIN


SLOT = 100
PLAN = fed.Plan(8, 12, SLOT, ((128, 24), (129, 16)))
LAYOUT = fed.packet.Layout(0b1101, 2)
NO = num(0, 1)


def vec(*ns):
    return 7, 5, tuple(map(num, ns))


def program(new, clamp=False):
    def raw(result, h, at, width):
        return Op(0, RAW+"f32", (), (num(139), h, at, (3, 3, ()), num(width, 2), num(4)), result)
    a = [
        Op(0, BIND, (), (num(217), vec(0, 0, 0, 2), num(0), NO), 1),
        Op(0, ANNOTATE, (), (num(216), 1, vec(13, 64 if new else 48)), 2),
        Op(0, CB, (), (num(59), 2, num(2)), 3),
        Op(0, "extract", (2,), (3,), 4),
    ]
    if new:
        if clamp:
            a.append(Op(0, MIN, (), (num(40), num(SLOT), num(200)), 5))
        a += [
            Op(0, HEAP, (), (num(218), 5 if clamp else num(SLOT), NO, NO), 6),
            Op(0, ANNOTATE, (), (num(216), 6, vec(11, 0)), 7),
            Op(0, "binary", (0,), (num(3), 4), 8),
            Op(0, CB, (), (num(59), 2, 8), 9),
            Op(0, "extract", (0,), (9,), 10),
            Op(0, "extract", (1,), (9,), 11),
        ]
    a += [
        Op(0, "binary", (0,), (num(2), 4), 12),
        Op(0, CB, (), (num(59), 2, 12), 13),
        Op(0, "extract", (3,), (13,), 14),
        Op(0, "binary", (10,), (14, num(3)), 15),
        Op(0, "binary", (7,), (15, num(2)), 16),
        Op(0, "binary", (0,), (num(16), 16), 17),
        Op(0, "binary", (10,), (14, num(12)), 18),
        Op(0, "binary", (0,), (18, num(4)), 19),
        Op(0, MIN, (), (num(40), 19, num(50)), 20),
        Op(0, HEAP, (), (num(218), 20, NO, NO), 21),
    ]
    for i in range(2):
        r, k = 128+i, 22+4*i
        if new:
            a.append(Op(0, "binary", (0,), (17+i*2, 10+i), k+2))
        else:
            a += [Op(0, BIND, (), (num(217), vec(r, r, 1, 0), num(r), NO), k),
                  Op(0, ANNOTATE, (), (num(216), k, vec(11, 0)), k+1)]
        a.append(raw(k+3, 7 if new else k+1, k+2 if new else 17+i*2, 3 if i == 0 else 7))
    return a + [raw(30, 7 if new else 23, 24 if new else 17, 1),
                Op(0, "store", (), (25, 29), None), Op(0, "term", (), (), None)]


def mutate(ops, result, **kwargs):
    return [replace(op, **kwargs) if op.result == result else op for op in ops]


class PixelProjection(unittest.TestCase):
    def test_exact_addresses_and_shared_offset_add(self):
        for clamp in (False, True):
            data = fed.compare(program(False), program(True, clamp), LAYOUT, PLAN)
            self.assertEqual(data["raw_loads"], 3)
            self.assertEqual(data["required_unbiased_end"], {128: 24, 129: 16})

    def test_wrong_word_offset_bias_mask_shape_or_heap(self):
        a, b = program(False), program(True, True)
        changes = [
            (5, dict(args=(num(40), num(SLOT), num(SLOT)))),
            (5, dict(args=(num(40), num(SLOT-1), num(200)))),
            (6, dict(args=(num(218), 5, NO, num(1, 1)))),
            (7, dict(args=(num(216), 6, vec(11, 1)))),
            (8, dict(args=(num(3), 12))),
            (9, dict(args=(num(59), 2, num(3)))),
            (10, dict(traits=(3,))),
            (15, dict(args=(14, num(2)))),
            (17, dict(args=(num(12), 16))),
            (24, dict(args=(16, 10))),
            (24, dict(traits=(1,))),
            (25, dict(args=(num(139), 7, 24, (3, 3, ()), num(1, 2), num(4)))),
            (25, dict(block=1)),
            (28, dict(args=(19, 10))),
            (29, dict(args=(num(139), 21, 28, (3, 3, ()), num(7, 2), num(4)))),
        ]
        for n, fields in changes:
            with self.subTest(result=n, fields=fields), self.assertRaises(ValueError):
                fed.compare(a, mutate(b, n, **fields), LAYOUT, PLAN)

    def test_forbid_escaped_address_users_and_effects(self):
        a, b = program(False), program(True, True)
        for v in (5, 6, 7, 8, 9, 10, 11, 24, 28, 17):
            c = b[:-1] + [Op(0, "store", (), (v, 29), None)] + b[-1:]
            with self.subTest(v=v), self.assertRaises(ValueError):
                fed.compare(a, c, LAYOUT, PLAN)

    def test_verify_logical_bound_and_packed_pattern_on_both_arms(self):
        a, b = program(False), program(True)
        with self.assertRaises(ValueError):
            fed.compare(a, b, LAYOUT, replace(PLAN, raw=((128, 20), (129, 16))))
        for result, args in [(15, (14, num(4))), (16, (15, num(1))), (17, (num(15), 16)),
                             (18, (14, num(3))), (19, (18, num(8)))]:
            with self.subTest(result=result), self.assertRaises(ValueError):
                fed.compare(*(mutate(o, result, args=args) for o in [a, b]), LAYOUT, PLAN)

    def test_drop_only_the_named_psv_rows(self):
        header = bytes(52)
        srv = lambda n: struct.pack("<6I", 4, 1, n, n, 11, 0)
        before = header + struct.pack("<II", 3, 24) + srv(129) + srv(252) + srv(128) + b"tail"
        expected = header + struct.pack("<II", 1, 24) + srv(252) + b"tail"
        self.assertEqual(fed.strip_psv(before, PLAN.regs), expected)
        with self.assertRaises(ValueError):
            fed.strip_psv(before, {128, 130})

    def test_last_raw_type_and_flag_only(self):
        prefix = [(1, (10,)), (2, ()), (7, (1,)), (7, (8,)), (7, (32,))]
        raw = [(19, tuple(b"struct.ByteAddressBuffer")), (20, (0, 3)), (8, (4, 0))]
        sampler = [(19, tuple(b"struct.SamplerState")), (20, (0, 3)), (8, (6, 0))]
        tail = [(11, ("view", 3)), (7, (64,))]
        types = prefix + raw + sampler + tail
        sampler_md = ((num(0), (3, 7, ()), "", num(2), num(12), num(1), num(0), None),)
        resources = (None, None, (), sampler_md)
        props = (num(0), num(0x40000010, 9))
        new, updated, flags = fed.erase_raw_type(types, 5, resources, props)
        self.assertEqual(flags, (num(0), num(0x40000000, 7)))
        self.assertEqual(updated[3][0][1], (3, 5, ()))
        self.assertEqual(new[0], (1, (8,)))
        self.assertEqual(new[-3:], [(8, (4, 0)), *tail])
        for bad in [types[:-1], types + [(7, (8,))],
                    prefix + raw + sampler[:2] + [(8, (5, 0))] + tail]:
            with self.assertRaises(ValueError):
                fed.erase_raw_type(bad, 5, resources, props)
        with self.assertRaises(ValueError):
            fed.erase_raw_type(types, 5, resources, (num(0), num(0x40000000, 9)))

    def test_exact_receipt(self):
        pair = "a"*16 + "+" + "b"*16
        log = "\r\n".join([f"projected {pair} offset=8 suffix=12 heap=100 raw=128:24,129:16",
                           "skipped " + pair[::-1], "fed projection pairs=2 accepted=1",
                           "test result: ok. 1 passed; 0 failed;"])
        self.assertEqual(fed.receipt(log)[0][pair], PLAN)
        for wrong in [log.replace("128:24,129:16", "129:16,128:24"), log.replace("129:", "128:"),
                      log.replace("129:16", "129:65540"), log.replace("heap=100", "heap=0"),
                      log.replace("pairs=2", "pairs=3"), log.replace("suffix=12", "suffix=13"),
                      log.replace("0 failed", "1 failed")]:
            with self.assertRaises(ValueError):
                fed.receipt(wrong)


if __name__ == "__main__":
    unittest.main()
