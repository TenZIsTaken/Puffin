"""Small synthetic subgraphs. No DXIL export or device required."""
from dataclasses import replace
from pathlib import Path
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_mask_walk as walk
from translation_mesh_link_audit import Op
from translation_pixel_projection import num


def shape():
    table = [None] * 21
    for token in (walk.T0, walk.T1, walk.MASK):
        table[token[1]] = token[1:]
    layout = dict(stage="Cs", form="base", packed="true", width=24, indexed=19, root=42,
                  bundle=0, rows=[(1, "Table", 0), (0, "Other(267)", 0)]+[None]*19,
                  table=table, cbvs=[(128, 0, 178)])
    psv = bytearray(52)
    struct.pack_into("<IIB", psv, 20, 32, 32, 5)
    struct.pack_into("<III", psv, 40, 32, 1, 1)
    props = (num(0), num(0), num(4), (num(32), num(1), num(1)), num(11), (num(32),))
    return layout, ({b"PSV0": psv}, None, (None, props))


def raw(pair):
    # Independent miniature IR for +84 (saturate then add bias) and
    # +20 (add bias then saturate). Treat %10 as the live-in base.
    ops = [
        Op(0, "extract", (), (("user", 1),), 11),
        Op(6, "binary", (8,), (11, num(26)), 12),
        Op(6, "binary", (10,), (12, num(12)), 13),
        Op(6, "binary", (0,) if pair else (11,), (10, num(20 if pair else 84)), 14),
    ]
    cap = num(2147483584)
    if pair:
        ops += [Op(6, "binary", (0,), (14, 13), 15),
                Op(6, "dx.op.binary.i32", (0, 32768, 28), (num(40), 15, cap), 17)]
    else:
        ops += [Op(6, "binary", (1,), (cap, 13), 15),
                Op(6, "dx.op.binary.i32", (0, 32768, 28), (num(40), 14, 15), 16),
                Op(6, "binary", (0,), (16, 13), 17)]
    args = num(139), walk.T1, 17, (3, 3, ()), num(3 if pair else 1, 2), num(4)
    ops.append(Op(6, "dx.op.rawBufferLoad.f32", (0, 32768, 30), args, 18))
    for i in range(2 if pair else 1):
        ops.extend((Op(6, "extract", (i,), (18,), 19+i), Op(6, "cast", (3, 11), (19+i,), 21+i)))
    return ops


class MaskWalkTests(unittest.TestCase):
    def test_shape_metadata_must_agree(self):
        layout, abi = shape()
        walk.check_shape(layout, abi, 2)
        for offset in (20, 24, 28, 40, 44, 48):
            _, other = shape()
            other[0][b"PSV0"][offset] ^= 1
            with self.subTest(offset=offset), self.assertRaises(ValueError):
                walk.check_shape(layout, other, 2)
        with self.assertRaises(ValueError):
            walk.check_shape(layout, (abi[0], None, (None, abi[2][1][:-1]+((num(64),),))), 2)

    def test_wrong_record_table_or_bias_slot(self):
        for field, index, value in (("rows", 1, (0, "Other(266)", 0)), ("table", 0, (0, 1, 0, 11)),
                                    ("table", 1, (1, 0, 27, 10)), ("table", 8, (8, 1, 6, 4))):
            layout, abi = shape()
            layout[field][index] = value
            with self.assertRaises(ValueError):
                walk.check_shape(layout, abi, 2)

    def test_valid_different_bias_orders(self):
        self.assertEqual(walk.Witness(raw(False)).raw(6, walk.T1, 10, 84), 19)
        self.assertEqual(walk.Witness(raw(True)).raw(6, walk.T1, 10, 20, 2), 19)

    def test_wrong_order_and_changed_expressions(self):
        for pair in (False, True):
            for result, at, value in ((12, 1, num(28)), (13, 1, num(15)), (14, 1, num(24)),
                                      (15, 1, num(0)), (18, 1, walk.T0), (18, 2, 14),
                                      (18, 3, num(0)), (18, 4, num(7, 2)), (18, 5, num(8))):
                seq = raw(pair)
                i = next(i for i, op in enumerate(seq) if op.result == result)
                args = list(seq[i].args)
                args[at] = value
                seq[i] = replace(seq[i], args=tuple(args))
                with self.subTest(pair=pair, result=result, at=at), self.assertRaises(ValueError):
                    walk.Witness(seq).raw(6, walk.T1, 10, 20 if pair else 84, 1+int(pair))

    def test_reject_status_use_dead_lane_and_extra_definition(self):
        seq = raw(True)
        for bad in (seq+[Op(6, "extract", (4,), (18,), 77)], seq[:-1],
                    seq+[replace(seq[1], result=77)], seq+[seq[0]]):
            with self.assertRaises(ValueError):
                walk.Witness(bad).raw(6, walk.T1, 10, 20, 2)

    def test_loop_budget_and_phi_edges(self):
        seq = [Op(6, "term", (7,), (), None), Op(7, "phi", (3, 6, 9), (num(0), 31), 30),
               Op(9, "binary", (0,), (30, num(1)), 31), Op(9, "compare", (36,), (31, num(4096)), 32),
               Op(9, "term", (7, 382), (32,), None), Op(382, "term", (), (), None)]
        walk.Witness(seq).timer(7, 6, 9)
        for index, change in ((1, dict(traits=(3, 9, 6))), (1, dict(args=(num(0), 32))),
                              (3, dict(traits=(37,))), (3, dict(args=(31, num(4095)))),
                              (4, dict(traits=(382, 7))), (5, dict(traits=(6,)))):
            bad = seq.copy()
            bad[index] = replace(bad[index], **change)
            with self.assertRaises(ValueError):
                walk.Witness(bad).timer(7, 6, 9)

    def test_mask_channel_z_and_wave_source(self):
        payload = (num(66), walk.MASK, num(0), 8, 9, 10, walk.UNDEF, walk.UNDEF, walk.UNDEF)
        seq = [Op(4, "dx.op.textureLoad.i32", (0, 32768, 26), payload, 11),
               Op(4, "extract", (0,), (11,), 12),
               Op(4, "dx.op.waveReadLaneFirst.i32", (0, 32768, 13), (num(118), 12), 13)]
        self.assertEqual(walk.Witness(seq).texture(4, (8, 9), 10), 13)
        for index, change in ((0, dict(args=payload[:5]+(num(0),)+payload[6:])),
                              (1, dict(traits=(1,))), (2, dict(args=(num(118), 10)))):
            bad = seq.copy()
            bad[index] = replace(bad[index], **change)
            with self.assertRaises(ValueError):
                walk.Witness(bad).texture(4, (8, 9), 10)


if __name__ == "__main__":
    unittest.main()
