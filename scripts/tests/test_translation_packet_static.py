"""Adversarial fixed root CBV checks, synthetic emitter-like operands only."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_packet_static as audit
from translation_mesh_link_audit import Op


def num(n):
    return 4, 3, (n * 2,)


def vec(*ns):
    return 7, 5, tuple(map(num, ns))


CB = "dx.op.cbufferLoadLegacy.i32"
LAYOUT = audit.packet.Layout(0b1010011, 1)


def program(offset, fixed):
    n = offset // 4
    ops = [
        Op(0, "dx.op.createHandleFromBinding", (), (num(217), vec(0, 0, 0, 2), num(0), num(0)), 1),
        Op(0, "dx.op.annotateHandle", (), (num(216), 1, vec(13, 4*(offset+8))), 2),
    ]
    if not fixed:
        ops += [Op(0, CB, (), (num(59), 2, num(n)), 3),
                Op(0, "extract", (1,), (3,), 4)]
        if n:
            ops.append(Op(0, "binary", (0,), (num(n), 4), 5))
    ops += [Op(0, CB, (), (num(59), 2, num(n) if fixed else (5 if n else 4)), 6),
            Op(0, "extract", (0,), (6,), 7)]
    if not fixed:
        ops.append(Op(0, "binary", (0,), (num(n+1), 4), 8))
    return ops + [
        Op(0, CB, (), (num(59), 2, num(n+1) if fixed else 8), 9),
        Op(0, "extract", (2,), (9,), 10),
        Op(0, "dx.op.createHandleFromHeap", (), (num(218), 10, num(0), num(0)), 11),
        Op(0, "dx.op.rawBufferLoad.i32", (), (num(139), 11, 7), 12),
        Op(0, "store", (), (7, 12), None),
        Op(0, "term", (), (), None),
    ]


def mutate(ops, result, **kwargs):
    return [replace(op, **kwargs) if op.result == result else op for op in ops]


class FixedPacket(unittest.TestCase):
    def test_zero_or_shifted_exact(self):
        for offset in range(0, 57, 4):
            r = audit.compare(program(offset, False), program(offset, True), LAYOUT, offset)
            self.assertEqual(r["changed_rows"], 2)
            self.assertEqual(r["removed_ops"], 4 if offset else 3)
            self.assertEqual(r["transitive_non_cb_reads_queries"], 1)
            self.assertEqual(r["transitive_heap_handles"], 1)

    def test_control_escapes_into_payload_or_control(self):
        a = program(4, False)
        for v in (1, 2, 3, 4, 5, 8, 9):
            for kind in ("store", "term"):
                x = a[:-1] + [Op(0, kind, (), (v,), None)] + a[-1:]
                with self.subTest(v=v, kind=kind), self.assertRaises(ValueError):
                    audit.expected(x, LAYOUT, 4)

    def test_rejects_malformed_dynamic_control(self):
        a = program(8, False)
        for changed in [mutate(a, 5, traits=(1,)), mutate(a, 8, args=(num(3), 7)),
                        mutate(a, 5, args=(num(1), 4)), mutate(a, 6, args=(num(59), 2, num(2))),
                        mutate(a, 4, traits=(2,)), mutate(a, 10, traits=(3,)),
                        mutate(a, 2, args=(num(216), 1, vec(13, 32)))]:
            with self.assertRaises(ValueError):
                audit.expected(changed, LAYOUT, 8)

    def test_rejects_residual_changes_even_at_valid_indices(self):
        a, b = program(8, False), program(8, True)
        for changed in [mutate(b, 6, args=(num(59), 2, num(3))),
                        mutate(b, 9, args=(num(59), 2, num(2))),
                        mutate(b, 10, traits=(0,)), mutate(b, 10, block=1),
                        mutate(b, 12, args=(num(139), 11, 10)),
                        mutate(b, 11, args=(num(218), 7, num(0), num(0))),
                        b[:-2] + [replace(b[-2], args=(12, 7))] + b[-1:],
                        b[:2] + a[2:4] + b[2:], b[:-2]+b[-1:]]:
            with self.assertRaises(ValueError):
                audit.compare(a, changed, LAYOUT, 8)

    def test_receipt_requires_unambiguous_acceptance(self):
        key = "a"*16 + "+" + "b"*16
        log = "\r\n".join([f"fixed eligibility {key} ms=true ps=true",
                           f"segment {key} ms mask=0000000000000003 zero=1",
                           f"segment {key} ps mask=0000000000000007 zero=0",
                           f"fixed {key} offset=4 width=4",
                           "fixed records checked=1 accepted=1 skipped_linked=4 skipped_vs=1",
                           "test result: ok. 1 passed; 0 failed;"])
        self.assertEqual(audit.receipt(log)[1]["skipped_linked"], 4)
        for bad in [log.replace("ms=true", "ms=false"), log.replace("ps mask", "ms mask"),
                    log.replace("offset=4", "offset=8"), log.replace("checked=1", "checked=2"),
                    log.replace("zero=1", "zero=7"), log.replace("1 passed", "0 passed")]:
            with self.assertRaises(ValueError):
                audit.receipt(bad)


if __name__ == "__main__":
    unittest.main()
