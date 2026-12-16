"""Synthetic scalar routes with direct exits, padded diamonds and misses."""
from copy import deepcopy
from dataclasses import replace
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_selector_routes as audit
from translation_selector_routes import Op, num


# Upper bits avoid accidental equality of the word with its projection.
# The fifth matching index sets the sign bit of the membership word.
HITS = {0: 1, 4: 2, 7: 4, 18: 8, 31: 1}
TABLE = tuple((i << 5) | HITS.get(i, 0) for i in range(32))
INCLUDE = (4, 3, (2*((1 << 32)-sum(1 << n for n in HITS))+1,))


def program(diamond=False, reduced=False):
    stream = []
    ids = iter(range(1, 1000))

    def emit(name, traits, *args):
        result = next(ids)
        stream.append(Op(b, name, traits, args, result))
        return result

    def term(*targets, cond=None):
        stream.append(Op(b, "term", targets, () if cond is None else (cond,), None))

    def store(v):
        stream.append(Op(b, "store", (3, 0), (("symbol", "scratch"), v), None))

    b = 0
    x = emit("dx.op.groupId.i32", (0, 32768, 5), num(94), num(0))
    key = emit("binary", (10,), num(31), x)
    ptr = emit("gep", (0, 12), ("symbol", "puffin.select.0"), num(0), key)
    word = emit("load", (3, 3, 0), ptr)
    a, c, d = [emit("binary", (0,), num(i), x) for i in range(3)]
    term(1)
    carry = [a, c, d] if diamond else [c]
    if reduced:
        b, miss, join = 1, 2, 3
        shift = emit("binary", (8,), INCLUDE, key)
        bit = emit("binary", (10,), shift, num(1))
        cond = emit("compare", (33,), num(0), bit)
        if diamond:
            field = emit("binary", (10,), num(15), word)
            hit = [x, word, field, a, num(0), num(0), c, num(0), d]
        else:
            hit = [num(0), a, word]
        term(join, miss, cond=cond)
        preds, columns = [miss, b], [[x]*len(hit), hit]
    else:
        stride = 4 if diamond else 1
        miss = 1+4*stride
        join = miss+5
        preds, columns = [], []
        for i in range(4):
            b = 1+i*stride
            mask = num(1 << i)
            bits = emit("binary", (10,), mask, word)
            cond = emit("compare", (32,), mask, bits)
            if diamond:
                term(b+2, b+1, cond=cond)
                b += 1
                term(b+2)
                b += 1
                term(b+1)
                b += 1
                carry = [emit("phi", (3, b-2, b-1), prior, num(0)) for prior in carry]
                hit = [x, word, bits, a, *carry[:2], c, carry[2], d]
            else:
                zero = emit("select", (), num(0), bits, cond)
                carry = [emit("select", (), word, carry[0], cond)]
                hit = [zero, a, word]
            preds.append(join-1-i)
            columns.append(hit)
            term(preds[-1], b+1, cond=cond)
        preds.append(miss)
        columns.append([x]*len(hit))
    b = miss
    for v in carry:
        store(v)
    term(join)
    for b in range(miss+1, join):
        term(join)
    b = join
    results = [emit("phi", (3, *preds), *column) for column in zip(*columns)]
    for v in results:
        store(v)
    term()
    return stream


def mutate(ops, i, **fields):
    copy = list(ops)
    copy[i] = replace(copy[i], **fields)
    return copy


def records(extra):
    """Minimal internally typed constant array and one metadata operand."""
    arr = [(1, (3,))]+[(4, (2*n,)) for n in range(32)]+[(1, (4,)), (7, tuple(range(2, 34)))]
    if extra:
        arr.extend([(1, (3,)), (4, INCLUDE[2]), (4, (1024,))])
    arr.extend([(1, (5,)), (3, ())])
    return {
        8: [(1, (1,)), (7, (4, 3, 35, 3, 3, 0)), (8, (6, 0, 0, 0))],
        9: [], 10: [], 11: arr, 12: [],
        14: [(1, (0, *b"puffin.select.0")), (1, (1, *b"main"))],
        15: [(2, (5, 37 if extra else 35)), (2, (6, 1))],
        17: [(1, (7,)), (2, ()), (7, (1,)), (7, (8,)), (7, (32,)),
             (11, (32, 3)), (8, (4, 0)), (21, (0, 0))],
    }


class Routes(unittest.TestCase):
    def test_original_paths_and_compact_projections(self):
        for diamond in (False, True):
            before, after = program(diamond), program(diamond, True)
            constants, result = audit.compare_ops(before, after, TABLE)
            self.assertEqual(constants, [INCLUDE, num(15)] if diamond else [INCLUDE])
            self.assertEqual(result["hit_keys"], 5)
            self.assertEqual(result["miss_keys"], 27)
            self.assertEqual(result["diamond"], diamond)
            self.assertEqual(result["outputs"], 9 if diamond else 3)
            self.assertEqual(result["carriers"], 3 if diamond else 1)
            graph = audit.Graph(before)
            route = graph.route()
            for n, value in enumerate(TABLE):
                hit, _ = graph.execute(route, n, value)
                self.assertEqual(hit, n in HITS)

    def test_all_membership_mutations_including_high_bit(self):
        a, b = program(), program(reduced=True)
        i = next(i for i, op in enumerate(b) if op.traits == (8,))
        for n in range(32):
            m = audit.literal(audit.word(INCLUDE) ^ (1 << n))
            with self.assertRaises(ValueError):
                audit.compare_ops(a, mutate(b, i, args=(m, b[i].args[1])), TABLE)

    def test_wrong_source_mask_side_entries_and_effects(self):
        a, b = program(), program(reduced=True)
        i = next(i for i, op in enumerate(a) if op.block == 1)
        for wrong in (
            mutate(a, 1, args=(num(63), 1)),
            mutate(a, i, traits=(11,)), mutate(a, i+1, traits=(33,)),
            mutate(a, i+2, name="dx.op.waveAllTrue"),
            mutate(a, i+3, args=(a[i].result, 1, a[i+1].result)),
            mutate(a, i+4, traits=(2, 9)), mutate(a, i-1, traits=(1, 2)),
            a[:i]+[Op(1, "store", (3, 0), (("symbol", "scratch"), 1), None)]+a[i:],
        ):
            with self.assertRaises(ValueError):
                audit.compare_ops(wrong, b, TABLE)

    def test_unknown_key_shift_and_masked_carrier_changes(self):
        a, b = program(True), program(True, True)
        i = next(i for i, op in enumerate(b) if op.block == 1)
        j = next(i for i, op in enumerate(b) if op.name == "phi")
        for wrong in (
            mutate(b, i, traits=(9,)), mutate(b, i, args=(INCLUDE, 1)),
            mutate(b, i+1, args=(b[i].result, num(3))), mutate(b, i+2, traits=(32,)),
            mutate(b, i+3, args=(num(7), 4)), mutate(b, i+3, args=(num(15), 2)),
            mutate(b, i+4, traits=(2, 3)), mutate(b, i+5, args=b[i+6].args),
            mutate(b, j, traits=(3, 1, 2)), mutate(b, j+2, args=(1, 4)),
            mutate(b, j+4, args=(1, 5)), mutate(b, j+5, args=(7, num(0))),
            mutate(b, j+6, args=(1, 7)), mutate(b, j+7, args=(1, num(1))),
            mutate(b, -2, traits=(3, 1)), b[:-2]+b[-1:],
        ):
            with self.assertRaises(ValueError):
                audit.compare_ops(a, wrong, TABLE)

    def test_diamond_phi_miss_only_and_hit_provenance(self):
        a, b = program(True), program(True, True)
        i = next(i for i, op in enumerate(a) if op.name == "phi")
        j = next(i for i, op in enumerate(a) if op.name == "phi" and len(op.args) == 5)
        for wrong in (
            mutate(a, i, traits=(3, 3, 2)), mutate(a, i, args=(6, num(0))),
            mutate(a, i, args=(5, num(7))),
            mutate(a, j, args=(2, *a[j].args[1:])),
            mutate(a, j, args=(*a[j].args[:-1], num(0))),
            mutate(a, -2, args=(("symbol", "scratch"), a[i].result)),
        ):
            with self.assertRaises(ValueError):
                audit.compare_ops(wrong, b, TABLE)

    def test_abi_requires_exact_additions_and_metadata_indices(self):
        old, new = records(False), records(True)
        extra = [INCLUDE, num(512)]
        audit.abi(old, new, extra)
        for section, i, op in (
            (8, 1, (7, (4, 2, 35, 3, 3, 0))), (11, -4, (4, (3,))),
            (11, -3, (4, (1026,))), (11, 4, (4, (30,))),
            (14, 0, (1, (0, *b"wrong"))), (15, 0, (2, (5, 35))), (17, 4, (7, (64,))),
        ):
            wrong = deepcopy(new)
            wrong[section][i] = op
            with self.assertRaises(ValueError):
                audit.abi(old, wrong, extra)

    def test_wrong_control_refused_before_decode(self):
        with self.assertRaisesRegex(ValueError, "scalar selector control"):
            audit.compare(next(iter(audit.SELECTOR)), b"a", b"b", b"c")


if __name__ == "__main__":
    unittest.main()
