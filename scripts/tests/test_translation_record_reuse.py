"""Synthetic residual and path attacks for the raw SRV forwarding proof."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_record_reuse as proof
from translation_mesh_link_audit import Op
from translation_pixel_projection import num, ANNOTATE, BIND, RAW


def vec(*fields):
    return 7, 8, tuple(num(v) for v in fields)


def edge(block, *successors):
    return Op(block, "term", successors, (num(1, 1),) if len(successors) == 2 else (), None)


def control():
    # One path to the repeated read includes a conditional join. The
    # destination itself is in a natural loop. All fields survive DCE.
    return [
        Op(0, BIND, (), (num(217), vec(1, 1, 2, 0), num(1), num(0, 1)), 1),
        Op(0, ANNOTATE, (), (num(216), 1, vec(11, 0)), 2),
        Op(0, "dx.op.groupId.i32", (), (num(94), num(0)), 3),
        Op(0, "binary", (7,), (3, num(9)), 4),
        Op(0, "binary", (0,), (4, num(16)), 5),
        Op(0, "dx.op.binary.i32", (), (num(40), 5, num(2147483584)), 6),
        Op(0, RAW+"f32", (), (num(139), 2, 6, (3, 3, ()), num(3, 2), num(4)), 7),
        Op(0, "extract", (1,), (7,), 8),
        edge(0, 1, 2),
        edge(1, 2),
        edge(2, 3),
        Op(3, "phi", (3, 2, 4), (num(0), 15), 9),
        Op(3, "binary", (7,), (3, num(9)), 10),
        Op(3, "binary", (0,), (10, num(16)), 11),
        Op(3, "dx.op.binary.i32", (), (num(40), 11, num(2147483584)), 12),
        Op(3, RAW+"f32", (), (num(139), 2, 12, (3, 3, ()), num(3, 2), num(4)), 13),
        Op(3, "extract", (0,), (13,), 14),
        edge(3, 4),
        Op(4, "binary", (0,), (9, num(1)), 15),
        edge(4, 3, 5),
        Op(5, "binary", (2, 31), (14, 8), 16),
        Op(5, "store", (3, 0), (3, 16), None),
        edge(5),
    ]


def patch(ops, at, **changes):
    return [replace(o, **changes) if o.result == at else o for o in ops]


def outer(ops):
    # Both production sites must be in loops. Keep a distinct preheader
    # outside the loop and a separate exit block.
    out = [edge(0, 1)]
    for op in ops:
        extra = {}
        if op.name == "term":
            extra = dict(traits=tuple(t + 1 for t in op.traits))
        elif op.name == "phi":
            extra = dict(traits=(op.traits[0], *(t + 1 for t in op.traits[1:])))
        out.append(replace(op, block=op.block + 1, **extra))
    return out[:-1] + [edge(6, 1, 7), edge(7)]


def checked(a, b, mode):
    return proof.check(outer(a), outer(b), mode)


def forwarded(ops):
    # Construct this independently of the auditor's last-use walk.
    return [replace(o, args=(7,)) if o.result == 14 else o
            for o in ops if o.result not in (10, 11, 12, 13)]


def matrix(trial):
    # Independent construction with three unrelated raw tuples and two
    # arms, each using three terms per scalar result.
    out = control()[:3]

    def load(b, row, dest):
        out.append(Op(b, RAW+"f32", (), (num(139), 2, num(row*16), (3, 3, ()),
                                        num(15, 2), num(4)), dest))

    def dot(b, source, at):
        for c in range(3):
            v = at + 2*c
            out.append(Op(b, "extract", (c,), (source,), v))
            if c:
                out.append(Op(b, "dx.op.tertiary.f32", (), (num(46), v, 20+c, v-1), v+1))
            else:
                out.append(Op(b, "binary", (2, 31), (v, 20), v+1))

    for i in range(3):
        load(0, i, 10+i)
        out.append(Op(0, "extract", (3,), (10+i,), 20+i))
    if trial:
        for i in range(3):
            dot(0, 10+i, 30+6*i)
    out.append(edge(0, 1, 2))
    for b in (1, 2):
        if not trial:
            for i in range(3):
                load(b, i, 100*b+i)
                dot(b, 100*b+i, 100*b+30+6*i)
        for i in range(3):
            out.append(Op(b, "store", (), (3, (0 if trial else b*100)+35+6*i), None))
        out.append(edge(b, 5))
    out.append(edge(5))
    return outer(out)


class RecordTests(unittest.TestCase):
    def test_loop_and_all(self):
        a = control()
        for mode in ("loop", "all"):
            result = checked(a, forwarded(a), mode)
            self.assertEqual(result["removed_ops"], 4)
            self.assertEqual(result["witnesses"], [
                dict(blocks=[1, 4], depths=(1, 2), mask=3, handle=2)])
        self.assertFalse(proof.Control(a).opportunities("loop"))
        # A single reference surviving outside the deleted load keeps
        # the shared add and shift in the exact residual.
        a.insert(-1, Op(5, "store", (), (3, 11), None))
        b = [replace(o, args=(7,)) if o.result == 14 else o for o in a if o.result not in (12, 13)]
        self.assertEqual(checked(a, b, "loop")["removed_ops"], 2)
        with self.assertRaises(ValueError):
            checked(a, forwarded(a), "loop")

    def test_distinguish_loop_depth(self):
        a = [o for o in control() if o.result not in (9, 15)]
        a = [edge(4, 5) if o.block == 4 else o for o in a]
        checked(a, forwarded(a), "all")
        with self.assertRaisesRegex(ValueError, "memory path"):
            checked(a, forwarded(a), "loop")

    def test_any_write_path_including_destination_suffix(self):
        for name in ("store", "cmpxchg", "atomic", "dx.op.barrier", "dx.op.atomicBinOp.i32",
                     "dx.op.rawBufferStore.i32", "dx.op.textureStore.f32", "unknown.operation"):
            for b in (0, 1, 3, 4):
                a = control()
                k = next(i for i, o in enumerate(a) if o.block == b and o.name == "term")
                a.insert(k, Op(b, name, (), (3,), None))
                with self.subTest(name=name, b=b), self.assertRaisesRegex(ValueError, "memory path"):
                    checked(a, forwarded(a), "loop")
        a = control()
        a.insert(6, Op(0, "store", (), (3, 3), None))
        checked(a, forwarded(a), "loop")

    def test_unproved_dominance_and_walk_budget(self):
        a = control()
        # The direct 0->2 edge now skips the producer.
        a[6:9] = [edge(0, 1, 2), replace(a[6], block=1), replace(a[7], block=1)]
        self.assertFalse(proof.Control(outer(a)).opportunities("all"))
        a = control()
        k = next(i for i, o in enumerate(a) if o.block == 1)
        a[k:k+1] = [edge(1, 7), *(edge(b, b+1) for b in range(7, 263)), edge(263, 2)]
        self.assertFalse(proof.Control(outer(a)).opportunities("all"))

    def test_address_order_handle_shape_and_status(self):
        a = control()
        load = next(o for o in a if o.result == 13)
        bad = [
            patch(a, 11, args=(num(16), 10)),
            patch(a, 11, traits=(1,)),
            patch(a, 11, traits=(0, 31)),
            patch(a, 10, args=(3, num(8))),
            patch(a, 12, args=(num(40), 11, num(2147483580))),
            patch(a, 14, traits=(2,)),
            patch(a, 14, traits=(4,)),
            patch(a, 13, name=RAW+"i32"),
            patch(a, 2, args=(num(216), 1, vec(4107, 0))),
            patch(a, 1, args=(num(217), vec(1, 1, 2, 1), num(1), num(0, 1))),
            patch(a, 13, args=(num(139), 2, 12, num(0), num(3, 2), num(4))),
            patch(a, 13, args=(*load.args[:4], num(1, 2), num(4))),
            patch(a, 13, args=(*load.args[:5], num(8))),
        ]
        other = patch(a, 13, args=(num(139), 90, *load.args[2:]))
        other.insert(2, replace(a[1], result=90))
        bad.append(other)
        for i, ops in enumerate(bad):
            with self.subTest(i=i), self.assertRaises(ValueError):
                checked(ops, forwarded(ops), "all")

    def test_no_edit_to_escape_effect_edge_or_phi(self):
        a = control()
        b = forwarded(a)
        mutations = [
            patch(b, 9, args=(15, num(0))),
            patch(b, 14, traits=(1,)),
            patch(b, 15, args=(9, num(2))),
            patch(b, 16, args=(8, 14)),
            [edge(0, 2, 1) if o.block == 0 and o.name == "term" else o for o in b],
            [o for o in b if o.name != "store"],
            [o for o in b if o.result != 14],
            a,
        ]
        for i, trial in enumerate(mutations):
            with self.subTest(i=i), self.assertRaises(ValueError):
                checked(a, trial, "loop")

    def test_reduced_ordered_dot_triple(self):
        a, b = matrix(False), matrix(True)
        result = proof.check(a, b, "reduce")
        self.assertEqual(result["reductions"], [1, 1, 1])
        self.assertEqual(result["removed_reads"], 6)
        for trial in (patch(b, 31, traits=(2,)),
                      patch(b, 31, args=(20, 30)),
                      patch(b, 33, args=(num(46), 32, 20, 31)),
                      patch(b, 35, args=(num(46), 34, 22, 31)),
                      patch(b, 35, args=(num(47), 34, 22, 33)),
                      patch(b, 30, args=(11,)),
                      patch(b, 34, traits=(3,)),
                      patch(b, 34, block=2),
                      [o for o in b if o.name != "store"]):
            with self.assertRaises(ValueError):
                proof.check(a, trial, "reduce")
        for bad in (patch(a, 132, traits=(0,)), patch(a, 135, args=(num(46), 134, 21, 133)),
                    patch(a, 131, traits=(2,))):
            with self.assertRaises(ValueError):
                proof.check(bad, b, "reduce")
        a.insert(8, Op(1, "dx.op.barrier", (), (), None))
        with self.assertRaises(ValueError):
            proof.check(a, b, "reduce")

    def test_switches(self):
        a = b"wave=32\nLARP_HOT_TABLES=loops\n"
        b = a + b"LARP_RECORD_REUSE=loop\n"
        proof.settings(a, b, "loop")
        for trial in (a, b + b"LARP_RECORD_REUSE=loop\n", b.replace(b"32", b"64"),
                      b + b"LARP_MESH_BIND=singles\n", b.replace(b"=loop\n", b"=all\n")):
            with self.assertRaises(ValueError):
                proof.settings(a, trial, "loop")


if __name__ == "__main__":
    unittest.main()
