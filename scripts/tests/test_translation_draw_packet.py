"""Mutation checks for the independent shared b0 reader."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_draw_packet as packet
from translation_mesh_link_audit import Op


def num(n):
    return 4, 3, (n*2,)


def vec(*numbers):
    return 7, 5, tuple(map(num, numbers))


CB = "dx.op.cbufferLoadLegacy.i32"
LAYOUT = packet.Layout(0b1010011, 1)


def program(offset):
    n = offset // 4
    rows = [
        Op(0, "dx.op.createHandleFromBinding", (), (num(217), vec(0, 0, 0, 2), num(0), num(0)), 1),
        Op(0, "dx.op.annotateHandle", (), (num(216), 1, vec(13, 4*(8+offset))), 2),
        Op(0, CB, (), (num(59), 2, num(n)), 3),
        Op(0, "extract", (1,), (3,), 4),
    ]
    if n:
        rows.append(Op(0, "binary", (0,), (num(n), 4), 5))
    return rows + [
        Op(0, CB, (), (num(59), 2, 5 if n else 4), 6),
        Op(0, "extract", (0,), (6,), 7),
        Op(0, "binary", (0,), (num(n+1), 4), 8),
        Op(0, CB, (), (num(59), 2, 8), 9),
        Op(0, "extract", (2,), (9,), 10),
        Op(0, "store", (), (7, 10), None),
        Op(0, "term", (), (), None),
    ]


def mutate(ops, result, **attrs):
    return [replace(op, **attrs) if op.result == result else op for op in ops]


class SharedPacket(unittest.TestCase):
    def test_only_displacement_and_row_zero_add_are_normalized(self):
        expected, base = packet.trace(program(0), LAYOUT, 0)
        for offset in range(4, 57, 4):
            result, shifted = packet.trace(program(offset), LAYOUT, offset)
            self.assertEqual(expected, result)
            self.assertEqual(shifted["row_adds"], base["row_adds"]+1)
            self.assertEqual(shifted["words_used"], 3)

    def test_prefix_must_stay_in_bounds_and_populated(self):
        for ops in (mutate(program(0), 8, args=(num(2), 4)),
                    mutate(program(0), 10, traits=(1,)),
                    mutate(program(0), 2, args=(num(216), 1, vec(13, 64)))):
            with self.assertRaises(ValueError):
                packet.trace(ops, LAYOUT, 0)

    def test_rejects_stale_handles_static_rows_and_wrong_offsets(self):
        for result, args in [
            (1, (num(217), vec(0, 0, 1, 2), num(0), num(0))),
            (3, (num(59), 2, num(0))),
            (5, (num(2), 7)),
            (6, (num(59), 2, num(2))),
            (8, (num(1), 4)),
            (8, (num(4), 4)),
        ]:
            with self.subTest(id=result), self.assertRaises(ValueError):
                packet.trace(mutate(program(8), result, args=args), LAYOUT, 8)
        for x in (1, 2, 5, 8, 9):
            bad = program(8) + [Op(0, "store", (), (x, 7), None)]
            with self.assertRaises(ValueError):
                packet.trace(bad, LAYOUT, 8)

    def test_different_valid_lane_or_side_effect_keeps_distinct_trace(self):
        original, _ = packet.trace(program(0), LAYOUT, 0)
        changed = program(8)
        changed[-2] = replace(changed[-2], args=(10, 7))
        for ops in (mutate(program(8), 10, traits=(0,)), changed):
            self.assertNotEqual(original, packet.trace(ops, LAYOUT, 8)[0])

    def test_both_segments_required_in_receipt(self):
        key = "a"*16 + "+" + "b"*16
        log = "\r\n".join([f"segment {key} vs mask=0000000000000003 zero=1",
                           f"segment {key} ps mask=0000000000000007 zero=0",
                           f"relocated {key} offset=4 width=4",
                           "pixel relocation checked=1 accepted=1",
                           "test result: ok. 1 passed; 0 failed;"])
        layouts, _ = packet.receipt(log)
        self.assertEqual(layouts[key]["ps"].width, 4)
        linked = log.replace("accepted=1", "accepted=1 linked=1")
        self.assertEqual(packet.receipt(linked.replace("vs", "ms"))[0][key]["ps"].width, 4)
        for malformed in (linked, linked.replace("linked=1", "linked=-1"),
                          log.replace("offset=4", "offset=8"), log.replace("vs", "ps"),
                          log.replace("accepted=1", "accepted=2"), log.replace("zero=1", "zero=3")):
            with self.assertRaises(ValueError):
                packet.receipt(malformed)


if __name__ == "__main__":
    unittest.main()
