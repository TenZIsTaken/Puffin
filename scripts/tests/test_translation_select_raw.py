"""Differential validation of the finite address proof. No private data."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_select_raw as proof
from translation_mesh_link_audit import Op


def num(x):
    return 4, 3, (x << 1,)


def sample(optimized, address_error=None, swap=False):
    ops = []
    def emit(name, *args, traits=(), block=9):
        result = len(ops) + 1
        ops.append(Op(block, name, traits, args, result))
        return result

    base = emit("input", block=8)
    shift = emit("shift", block=8)
    x = emit("selector", block=8)
    tag = emit("buffer", block=8)
    limit = emit("binary", num(16380), shift, traits=(1,))
    k = emit(proof.MIN, num(40), num(7), x)
    advance = emit("binary", k, num(4), traits=(7,))
    cursor = emit("binary", base, advance, traits=(0,))
    if not optimized:
        tests = [emit("compare", num(n), k, traits=(32,)) for n in range(1, 8)]
    def load(root, offset):
        address = emit("binary", num(offset), root, traits=(0,))
        clipped = emit(proof.MIN, num(40), address, limit)
        safe = emit("binary", clipped, shift, traits=(0,))
        data = emit(proof.RAW, num(139), tag, safe, (3, 3, ()), num(1), num(4))
        return emit("extract", data, traits=(0,))

    result = [load(base, 8192+4*j) for j in range(3)]
    for i in range(24):
        start = 256 + i * 128
        if optimized:
            chosen = load(cursor, start+(address_error if i == 23 and address_error else 0))
        else:
            chosen = load(base, start)
            for j in range(1, 8):
                other = load(base, start+16*j)
                predicate = tests[5 if swap and j == 7 and i == 1 else j-1]
                chosen = emit("select", other, chosen, predicate)
        result.append(chosen)
    ops.append(Op(9, "term", (10,), (), None))
    emit("store", *result, block=10)
    return ops


class ProofTests(unittest.TestCase):
    def test_all_indices_and_wrapping_offsets(self):
        proof.validate(proof.Slice(sample(False)), proof.Slice(sample(True)))
        self.assertEqual(proof.add(proof.add(("base", 0), (1 << 32)-16), 16), ("base", 0))
        self.assertEqual(proof.add((1 << 32)-8, 16), 8)

    def test_wrong_row_for_one_lane(self):
        with self.assertRaisesRegex(ValueError, "outgoing value"):
            proof.validate(proof.Slice(sample(False, swap=True)), proof.Slice(sample(True)))

    def test_same_set_different_outgoing_values(self):
        bad = sample(True)
        bad[-1] = replace(bad[-1], args=bad[-1].args[::-1])
        with self.assertRaisesRegex(ValueError, "outgoing value"):
            proof.validate(proof.Slice(sample(False)), proof.Slice(bad))

    def test_no_new_issue_or_alias_proof_loss(self):
        left = proof.Slice(sample(False))
        with self.assertRaises(ValueError):
            proof.validate(left, proof.Slice(sample(True, 4)))
        bad = sample(True)
        for name, change in (
            ("binary", dict(traits=(0,))),
            (proof.MIN, dict(args=(num(40), num(8), 3))),
            (proof.RAW, dict(name="dx.op.bufferStore.f32")),
            (proof.RAW, dict(traits=(1,))),
            (proof.RAW, dict(args=(num(139), 1, 4, 3, 1, 4))),
        ):
            i = next(j for j, op in enumerate(bad) if op.name == name)
            with self.subTest(name=name, change=change), self.assertRaises(ValueError):
                proof.validate(left, proof.Slice(bad[:i] + [replace(bad[i], **change)] + bad[i+1:]))


if __name__ == "__main__":
    unittest.main()
