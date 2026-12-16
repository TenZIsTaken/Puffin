"""Synthetic positive and adversarial operation streams for grouped MS rows."""
from collections import Counter
from contextlib import redirect_stderr, redirect_stdout
from dataclasses import replace
from io import StringIO
import json
from pathlib import Path
import sys
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_mesh_batch as audit
from translation_mesh_link_audit import Op
from translation_pixel_projection import ANNOTATE, BIND, CB, RAW, num


def props(kind, size):
    return 7, 7, (num(kind), num(size))


def binding(reg, space, kind):
    desc = 7, 8, (num(reg), num(reg), num(space), num(kind, 2))
    return num(217), desc, num(reg), num(0, 1)


def edge(block, *dest):
    return Op(block, "term", dest, (num(1, 1),) if len(dest) == 2 else (), None)


CALL = (0, 32768, 15)


def stream(batch, rows=2, bootstrap=1, fold=False, shift=False, capacity=4):
    """Two dynamic reads, an unrelated t252 load and a genuine backedge."""
    ops = [
        Op(0, BIND, (), binding(0, 0, 2), 1),
        Op(0, ANNOTATE, (), (num(216), 1, props(13, rows*16*(capacity if batch else 1))), 2),
    ]
    if batch:
        ops.extend([
            Op(0, audit.GROUP, CALL, (num(94), num(1)), 31),
            Op(0, "binary", (7,) if shift else (2,),
               (31, num(rows.bit_length()-1 if shift else rows)), 32),
        ])
        if not fold:
            ops.append(Op(0, "binary", (0,), (num(bootstrap), 32), 33))
    initial = (32 if fold else 33) if batch else num(bootstrap)
    ops.extend([
        Op(0, CB, (), (num(59), 2, initial), 3),
        Op(0, "extract", (0,), (3,), 4),
        Op(0, "binary", (0,), (num(rows-1), 4), 5),
    ])
    if batch:
        ops.append(Op(0, "binary", (0,), (5, 32), 34))
    ops.extend([
        Op(0, CB, (), (num(59), 2, 34 if batch else 5), 6),
        Op(0, "extract", (2,), (6,), 7),
        Op(0, audit.GROUP, CALL, (num(94), num(0)), 8),
    ])
    if batch:
        ops.append(Op(0, "binary", (0,), (4, 32), 35))
    ops.extend([
        Op(0, CB, (), (num(59), 2, 35 if batch else 4), 9),
        Op(0, "extract", (1,), (9,), 10),
        Op(0, BIND, (), binding(252, 1, 0), 11),
        Op(0, ANNOTATE, (), (num(216), 11, props(11, 0)), 12),
        Op(0, RAW + "i32", (), (num(139), 12, 10, (3, 3, ()), num(1, 2), num(4)), 13),
        Op(0, "extract", (0,), (13,), 14),
        edge(0, 1),
        Op(1, "phi", (3, 0, 2), (7, 16), 15),
        edge(1, 2, 3),
        Op(2, "binary", (0,), (15, 14), 16),
        edge(2, 1),
        Op(3, "dx.op.setMeshOutputCounts", (), (num(168), num(3), num(1)), None),
        Op(3, "dx.op.emitIndices", (), (num(169), 8, 15, num(1), num(2)), None),
        edge(3),
    ])
    return ops


def patch(ops, key, **changes):
    assert sum(o.result == key or o.name == key for o in ops) == 1
    return [replace(o, **changes) if o.result == key or o.name == key else o for o in ops]


class MeshBatch(unittest.TestCase):
    def setUp(self):
        self.before = stream(False)
        self.after = stream(True)

    def test_exact_including_phi_and_renumbering(self):
        for n in (2, 3, 4):
            for shift in (False, True):
                if n == 3 and shift:
                    continue
                after = stream(True, rows=n, shift=shift)
                def rename(x):
                    return x+103 if isinstance(x, int) else x
                after = [replace(o, result=rename(o.result), args=tuple(map(rename, o.args))) for o in after]
                row = audit.compare_ops(stream(False, rows=n), after, 4*n)
                self.assertEqual(row["local_rows"], [1, n-1, 0])
                self.assertEqual(row["phi_edges"], 2)
                self.assertEqual(row["bootstrap_dword"], 4)
                self.assertEqual(row["batch_dwords"], 16*n)
                self.assertEqual(row["scale"], "shl" if shift else "mul")

    def test_only_literal_zero_can_fold(self):
        row = audit.compare_ops(stream(False, bootstrap=0), stream(True, bootstrap=0, fold=True), 8)
        self.assertTrue(row["folded_literal_zero"])
        self.assertEqual(row["bootstrap_dword"], 0)
        self.reject(stream(True, fold=True))
        missing = [o for o in self.after if o.result != 35]
        self.reject(patch(missing, 9, args=(num(59), 2, 32)))

    def test_capacity_changes_extent_never_stride(self):
        for rows in (2, 3, 4):
            before = stream(False, rows=rows)
            for capacity in (2, 3, 4):
                for shift in ((False,) if rows == 3 else (False, True)):
                    trial = stream(True, rows=rows, shift=shift, capacity=capacity)
                    result = audit.compare_ops(before, trial, 4*rows, capacity)
                    self.assertEqual(result["capacity"], capacity)
                    self.assertEqual(result["batch_dwords"], 4*rows*capacity)
                    self.assertEqual(result["stride_rows"], rows)
                    for other in {2, 3, 4} - {capacity}:
                        with self.assertRaises(ValueError):
                            audit.compare_ops(before, trial, 4*rows, other)
                if rows != capacity:
                    trial = stream(True, rows=rows, capacity=capacity)
                    with self.assertRaises(ValueError):
                        audit.compare_ops(before, patch(trial, 32, args=(31, num(capacity))),
                                          4*rows, capacity)

    def test_capacity_checked_on_metadata_and_annotation_independently(self):
        def compare(expected, metadata, annotation):
            decoded = [(8, "abi", self.before, Counter()),
                       (8*metadata, "abi", stream(True, capacity=annotation), Counter())]
            with mock.patch.object(audit, "decode", side_effect=decoded):
                return audit.compare(b"base", b"trial", expected)

        for capacity in (2, 3, 4):
            row = compare(capacity, capacity, capacity)
            self.assertEqual(row["batch_dwords"], 8*capacity)
            for wrong in {2, 3, 4} - {capacity}:
                with self.assertRaises(ValueError):
                    compare(capacity, wrong, capacity)
                with self.assertRaises(ValueError):
                    compare(capacity, capacity, wrong)
        for invalid in (0, 1, 5, True, 2.0, "3", None):
            with self.assertRaises(ValueError):
                audit.compare_ops(self.before, self.after, 8, invalid)
            with self.assertRaises(ValueError):
                compare(invalid, 4, 4)

    def test_capacity_cli_all_pairs_default_and_rejection(self):
        def run(*extra):
            args = ["audit", "--pair", "a", "b", "--pair", "c", "d", *extra]
            def compare(old, new, capacity):
                return dict(base_sha256=old, capacity=capacity)
            with mock.patch.object(sys, "argv", args), \
                    mock.patch.object(audit.hot.joint, "read", side_effect=str), \
                    mock.patch.object(audit, "compare", side_effect=compare), \
                    redirect_stdout(StringIO()) as out, redirect_stderr(StringIO()):
                audit.main()
                return [row["capacity"] for row in json.loads(out.getvalue())["pairs"]]

        self.assertEqual(run(), [4, 4])
        for capacity in (2, 3, 4):
            self.assertEqual(run("--capacity", str(capacity)), [capacity, capacity])
        for extra in (["--capacity", "2", "--capacity", "3"], ["--cap", "3"],
                      ["--capacity", "+2"], ["--capacity", "03"], ["--capacity", "1"],
                      ["--capacity", "5"], ["--capacity"]):
            with self.assertRaises(SystemExit) as error:
                run(*extra)
            self.assertEqual(error.exception.code, 2)

    def reject(self, trial):
        with self.assertRaises(ValueError):
            audit.compare_ops(self.before, trial, 8)

    def test_axis_count_and_stride(self):
        for register, axis in ((31, 0), (31, 2), (8, 1), (8, 2)):
            self.reject(patch(self.after, register, args=(num(94), num(axis))))
        self.reject(patch(self.after, 31, traits=(0, 32768, 16)))
        self.reject(patch(self.after, 32, args=(31, num(3))))
        self.reject(patch(self.after, 32, traits=(2, 1)))
        self.reject(patch(self.after, 32, traits=(7,)))
        self.reject(patch(self.after, 32, args=(8, num(2))))
        self.reject(self.after + [Op(0, audit.GROUP, CALL, (num(94), num(1)), 80)])
        with self.assertRaises(ValueError):
            audit.compare_ops(stream(False, rows=3), stream(True, rows=3, shift=True), 12)

    def test_bootstrap_dynamic_and_extent(self):
        self.reject(patch(self.after, 2, args=(num(216), 1, props(13, 32))))
        self.reject(patch(self.after, 3, args=(num(59), 2, num(1))))
        self.reject(patch(self.after, 33, args=(num(0), 32)))
        self.reject(patch(self.after, 34, args=(num(1), 32)))
        self.reject(patch(self.after, 34, args=(33, 32)))
        self.reject(patch(self.after, 35, block=1))
        self.reject(patch(self.after, 35, traits=(0, 3)))
        self.reject(patch(self.after, 9, args=(num(59), 2, 4)))
        self.reject(patch(self.after, 7, traits=(1,)))
        self.reject(patch(self.after, 6, args=(num(59), 2, 35)))

    def test_reject_even_if_both_sides_match(self):
        for key, change in [
            (8, dict(args=(num(94), num(1)))),
            (8, dict(name="dx.op.threadId.i32")),
            (5, dict(args=(num(2), 4))),
            (5, dict(args=(num(1), 3))),
            (7, dict(traits=(0,))),
            (11, dict(args=binding(252, 1, 1))),
            (12, dict(args=(num(216), 11, props(11 | 4096, 0)))),
            (13, dict(name="dx.op.rawBufferStore.i32")),
            (14, dict(name="atomic")),
            (16, dict(args=(15, 4))),
        ]:
            with self.subTest(key=key, mutation=change), self.assertRaises(ValueError):
                audit.compare_ops(patch(self.before, key, **change), patch(self.after, key, **change), 8)
        with self.assertRaises(ValueError):
            audit.compare_ops(stream(False, bootstrap=2), stream(True, bootstrap=2), 8)

    def test_every_edge_operand_and_effect_is_preserved(self):
        self.reject(patch(self.after, 15, traits=(3, 2, 0)))
        self.reject(patch(self.after, 15, args=(7, 14)))
        self.reject(patch(self.after, 15, args=(7, 32)))
        self.reject(patch(self.after, 15, args=(7, 81)))
        self.reject(patch(self.after, 11, args=binding(251, 1, 0)))
        self.reject(patch(self.after, 13, args=(num(139), 12, 10, (3, 3, ()), num(3, 2), num(4))))
        self.reject(patch(self.after, "dx.op.emitIndices", args=(num(169), 31, 15, num(1), num(2))))
        self.reject([edge(1, 3, 2) if o.name == "term" and o.block == 1 else o for o in self.after])
        moved = self.after.copy()
        moved[-3], moved[-2] = moved[-2], moved[-3]
        self.reject(moved)

    def test_non_module(self):
        with self.assertRaises(ValueError):
            audit.compare(b"DXBC", b"DXBC")


if __name__ == "__main__":
    unittest.main()
