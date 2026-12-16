"""Adversarial control-flow and expression fixtures for the mesh path checker."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_mesh_repeat as check
from translation_mesh_link_audit import Op, Stage

ZERO = ("u", 0)
ONE = ("u", 1)
RAW = "dx.op.rawBufferLoad.i32"


def stage(fused):
    # Match the shape and number of labels, without any private data.
    steps = []
    value = 1000
    shift = 8 if fused else 0

    def emit(k, name, args, traits=()):
        nonlocal value
        value += 1
        steps.append(Op(k, name, traits, args, value))
        return value

    def branch(k, *out, cond=None):
        steps.append(Op(k, "term", out, () if cond is None else (cond,), None))

    for k in range(63):
        branch(k, k + 1)
    for _ in range(check.PRELUDE):
        emit(63, "binary", (ONE, ZERO), (7,))
    a, b, c = 1001, 1002, 1003
    live = {}
    for off in ([0] if fused else [0, 8]):
        branch(63+off, 65+off, 64+off, cond=a)
        read = emit(64+off, RAW, (1004, ZERO))
        lhs = emit(64+off, "binary", (read, ONE), (2, 0))
        branch(64+off, 66+off)
        branch(65+off, 66+off)
        for j in range(3):
            live[off, j] = emit(66+off, "phi", (ZERO, lhs), (4, 65+off, 64+off))
        branch(66+off, 70+off, 67+off, cond=b)
        other = emit(67+off, "dx.op.sampleLevel.f32", (1005, ONE))
        if fused:
            emit(67, "dx.op.sampleLevel.f32", (1005, ONE))
        branch(67+off, 69+off, 68+off, cond=c)
        inner = emit(68+off, "binary", (other, ONE), (1,))
        for k in (68, 69, 70):
            branch(k+off, 71+off)
        for j in range(8 if fused else 4):
            live[off, 3+j] = emit(71+off, "phi", (ZERO, other, inner), (4, 70+off, 69+off, 68+off))
    at = 79-shift
    emit(at, "binary", (live[0, 0], live[0 if fused else 8, 3]))
    for k in range(at, 180-shift):
        branch(k, k+1)
    branch(180-shift)
    return Stage([], steps, {}, (), ())


def mutate(s, block, name, fn):
    ops = list(s.ops)
    i = next(i for i, op in enumerate(ops) if op.block == block and op.name == name)
    ops[i] = fn(ops[i])
    return replace(s, ops=ops)


class TestVerifier(unittest.TestCase):
    def setUp(self):
        self.a, self.b = stage(False), stage(True)

    def test_all_paths(self):
        report = check.compare(self.a, self.b)
        self.assertEqual(len(report["paths"]), 6)
        self.assertEqual(report["predicates"], 3)
        self.assertEqual(sorted(x["removed_reads"] for x in report["paths"]), [0, 0, 0, 1, 1, 1])

    def test_changed_programs(self):
        for block, name, change in [
            (64, RAW, dict(args=(1004, ONE))),
            (64, "binary", dict(traits=(2, 1))),
            (64, RAW, dict(name="dx.op.waveReadLaneFirst.i32")),
            (63, "term", dict(args=(1003,))),
            (67, "term", dict(traits=(68, 69))),
            (67, "dx.op.sampleLevel.f32", dict(name="binary")),
            (71, "phi", dict(traits=(4, 68, 70, 69))),
            (71, "phi", dict(traits=(4, 69, 69, 68))),
            (66, "term", dict(traits=(70, 63))),
            (62, "term", dict(traits=(64,))),
            (71, "binary", dict(traits=(2,))),
        ]:
            with self.subTest(block=block, name=name, change=change), self.assertRaises(ValueError):
                check.compare(self.a, mutate(self.b, block, name, lambda op: replace(op, **change)))

    def test_operand_order_and_branch_local_inputs(self):
        with self.assertRaises(ValueError):
            check.compare(self.a, mutate(self.b, 64, "binary", lambda op: replace(op, args=op.args[::-1])))
        with self.assertRaises(ValueError):
            check.compare(self.a, mutate(self.b, 66, "phi", lambda op: replace(op, args=op.args[::-1])))

    def test_same_scalar_reads_cannot_merge_distinct_active_masks(self):
        access = ("dx.op.createHandleFromHeap", ("term", 1))
        shared = {k: (None, None, None, {1: access}) for k in range(2)}
        separate = {k: (None, None, None, {k: access}) for k in range(2)}
        self.assertNotEqual(check.activations(shared, shared), check.activations(separate, shared))
        self.assertEqual(check.activations(shared, shared), check.activations(shared, separate))


if __name__ == "__main__":
    unittest.main()
