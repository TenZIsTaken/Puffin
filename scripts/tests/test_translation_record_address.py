"""Synthetic private address slices and bounded loop checks."""
from dataclasses import replace
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_record_address as ar
from translation_mesh_link_audit import Op
from translation_record_address import num


def loop(before):
    ops = [Op(0, "term", (1,), (), None),
           Op(1, "phi", (3, 0, 1), (num(0), 41), 1),
           Op(1, "phi", (3, 0, 1), (num(0), 42), 2),
           Op(1, "binary", (10,), (num(12), num(12)), 3),
           Op(1, "binary", (2,), (2, num(60)), 4)]
    if before:
        ops.append(Op(1, "binary", (1,), (num(2147483584), 3), 5))
    else:
        ops.append(Op(1, "binary", (0,), (3, 4), 5))
    for i, off in enumerate((0, 8, 16, 24, 52)):
        n = 10+5*i
        if before:
            ops.append(Op(1, "binary", (0,), (4, num(off)), n))
            ops.append(Op(1, ar.UM, (0, 32768, 26), (num(40), n, 5), n+1))
            ops.append(Op(1, "binary", (0,), (n+1, 3), n+2))
        else:
            ops.append(Op(1, "binary", (0,), (5, num(off)), n+2))
        ops.append(Op(1, ar.RAW, (0, 32768, 32),
                      (num(139), 3, n+2, (3, 3, ()), (4, 2, (6,)), num(4)), n+3))
    ops.extend([Op(1, "binary", (0,), (1, num(1)), 41),
                Op(1, "binary", (0,), (2, num(1)), 42),
                Op(1, "compare", (35,), (41, num(256)), 43),
                Op(1, "binary", (11,), (43, 43), 44),
                Op(1, "term", (2, 1), (44,), None),
                Op(2, "term", (), (), None)])
    return SimpleNamespace(ops=ops, abi=(), deps=(), rows=(), accesses={})


def alter(stage, ident, **kwargs):
    i = next(n for n, o in enumerate(stage.ops) if o.result == ident)
    stage.ops[i] = replace(stage.ops[i], **kwargs)


@patch.object(ar, "HEADS", {1: 60})
class Address(unittest.TestCase):
    def test_enumerates_all_values(self):
        result = ar.compare(loop(True), loop(False))
        self.assertEqual(result["addresses"], 5120)
        self.assertEqual(result["trial_headers"][1]["last_byte"], 15371)

    def test_requires_common_increment_and_exit(self):
        for ident, args in [(1, (num(1), 41)), (42, (2, num(2))), (43, (41, num(257)))]:
            trial = loop(False)
            alter(trial, ident, args=args)
            with self.assertRaises(ValueError):
                ar.compare(loop(True), trial)

    def test_inverted_exit_or_extra_entry(self):
        for branch in ((1, 2), (2, 1)):
            trial = loop(False)
            if branch[0] == 1:
                trial.ops[-2] = replace(trial.ops[-2], traits=branch)
            else:
                trial.ops[-1] = replace(trial.ops[-1], traits=(1,))
            with self.assertRaises(ValueError):
                ar.inspect(trial.ops, False)

    def test_distinct_in_record_address_fails(self):
        trial = loop(False)
        alter(trial, 12, args=(5, num(4)))
        with self.assertRaisesRegex(ValueError, "address mismatch"):
            ar.compare(loop(True), trial)

    def test_lost_bias_and_wrapped_end_fail(self):
        for ident, args in [(3, (num(12), num(16))), (32, (5, num(56))), (4, (2, num(1 << 30)))]:
            trial = loop(False)
            alter(trial, ident, args=args)
            with self.assertRaises(ValueError):
                ar.inspect(trial.ops, False)

    def test_extra_usage_does_not_disappear(self):
        trial = loop(False)
        trial.ops.insert(-2, Op(1, "binary", (0,), (5, num(1)), 45))
        with self.assertRaisesRegex(ValueError, "escapes"):
            ar.inspect(trial.ops, False)

    def test_memory_or_interface_change(self):
        trial = loop(False)
        alter(trial, 13, traits=(0, 32768, 33))
        with self.assertRaisesRegex(ValueError, "residual"):
            ar.compare(loop(True), trial)
        trial = loop(False)
        trial.rows = (1,)
        with self.assertRaisesRegex(ValueError, "interface"):
            ar.compare(loop(True), trial)


if __name__ == "__main__":
    unittest.main()
