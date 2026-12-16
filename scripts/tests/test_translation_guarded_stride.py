"""Synthetic mutations for the guarded-stride archive checker. No private inputs."""
from dataclasses import replace
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_guarded_stride as proof
from translation_mesh_link_audit import Op

DIM = 49


def n(k, t=3):
    return (4, t, (2*k,))


def sample(wide):
    """Build the same interior loop twice, with unrelated SSA numbers."""
    ops = []
    labels = {}
    step = 101 if wide else 13
    slow, fast, join = 2, 3, 4
    latch = 5 if wide else 2
    body = join if wide else 1
    backedge = 50000
    after_setup = False

    def emit(b, name, traits, *args, tag=None, result=None):
        # A distinct, empty preheader follows descriptor initialization.
        if after_setup:
            b += 1
            if name == "term":
                traits = tuple(block + 1 for block in traits)
            elif name == "phi":
                traits = (traits[0], *(block + 1 for block in traits[1:]))
        if tag is not None:
            labels[tag] = len(ops)
        if name != "term" and result is None:
            result = (len(ops)+1)*step
        ops.append(Op(b, name, traits, args, result))
        return result

    def call(b, name, t, opcode, *args, tag=None):
        return emit(b, "dx.op."+name, (0, 32768, t), n(opcode), *args, tag=tag)

    def read(b, addr, mask, tag):
        return call(b, "rawBufferLoad.f32", 25, 139, handle, addr, (3, 3, ()),
                    n(mask, 2), n(4), tag=tag)

    bind = call(0, "createHandleFromBinding", 17, 217, (7, 8, (n(0), n(0), n(0), n(2, 2))),
                n(0), n(0, 1))
    cb = call(0, "annotateHandle", 19, 216, bind, (7, 7, (n(13), n(16))))
    row = call(0, "cbufferLoadLegacy.i32", 21, 59, cb, n(0))
    slot = emit(0, "extract", (0,), row)
    packed = emit(0, "extract", (1,), row)
    heap = call(0, "createHandleFromHeap", 27, 218, slot, n(0, 1), n(0, 1), tag="heap")
    handle = call(0, "annotateHandle", 19, 216, heap, (7, 7, (n(11), n(0))))
    emit(0, "term", (1,))
    after_setup = True
    if wide:
        dims = call(0, "getDimensions", DIM, 72, handle, (3, 3, ()), tag="query")
        size = emit(0, "extract", (0,), dims, tag="width")
        cap = call(0, "binary.i32", 23, 40, size, n(0x7fff_ffc4), tag="cap")
        floor = call(0, "binary.i32", 23, 39, cap, n(91), tag="floor")
        threshold = emit(0, "binary", (1,), floor, n(91), tag="cut")
    emit(0, "term", (1,))
    counter = emit(1, "phi", (3, 0, latch), n(0), backedge, tag="iteration")
    raw = read(1, counter, 1, "index")
    data = emit(1, "extract", (0,), raw)
    index = emit(1, "cast", (3, 11), data)
    base = emit(1, "binary", (2,), index, n(84))
    off = emit(1, "binary", (0,), base, n(4))
    scale = emit(1, "binary", (8,), packed, n(26))
    bias = emit(1, "binary", (10,), scale, n(12))
    bound = emit(1, "binary", (1,), n(0x7fff_ffc0), bias)
    if wide:
        ok = emit(1, "compare", (36,), base, threshold, tag="test")
        emit(1, "term", (fast, slow), ok, tag="gate")
    arm = slow if wide else 1
    fields = []
    for i in range(19):
        if i:
            off = emit(arm, "binary", (0,), base, n(4*i+4))
        clamp = call(arm, "binary.i32", 23, 40, off, bound, tag=f"clamp{i}")
        at = emit(arm, "binary", (0,), clamp, bias)
        load = read(arm, at, 1, f"scalar{i}")
        fields.append(emit(arm, "extract", (0,), load))
        if not wide and i == 8:
            bitcast = emit(arm, "cast", (3, 11), fields[8])
    if wide:
        emit(slow, "term", (join,))
        start = emit(fast, "binary", (0,), base, bias)
        lanes = []
        for i in range(5):
            at = emit(fast, "binary", (0,), start, n(4+16*i), tag=f"offset{i}")
            width = 4 if i < 4 else 3
            load = read(fast, at, (1 << width)-1, f"vector{i}")
            for j in range(width):
                lanes.append(emit(fast, "extract", (j,), load, tag=f"lane{len(lanes)}"))
        emit(fast, "term", (join,))
        fields = [emit(join, "phi", (4, fast, slow), x, y, tag=f"phi{i}")
                  for i, (x, y) in enumerate(zip(lanes, fields))]
        bitcast = emit(join, "cast", (3, 11), fields[8], tag="cast")
    total = emit(body, "consumer", (1,), bitcast, *fields, tag="consumer")
    emit(body, "term", (latch,))
    carried = emit(latch, "phi", (3, body), total, tag="edge")
    emit(latch, "binary", (0,), counter, n(1), result=backedge)
    out = emit(latch, "compare", (35,), backedge, n(15))
    emit(latch, "term", (latch+1, 1), out, tag="latch")
    emit(latch+1, "output", (), carried, tag="output")
    emit(latch+1, "term", ())
    return ops, labels


class GuardedStrideTests(unittest.TestCase):
    def setUp(self):
        self.old, _ = sample(False)
        self.new, self.labels = sample(True)

    def refuse(self, label, **edits):
        trial = self.new.copy()
        k = self.labels[label]
        trial[k] = replace(trial[k], **edits)
        with self.subTest(label=label, edits=edits):
            with self.assertRaises(ValueError):
                proof.compare(self.old, trial, DIM)

    def operand(self, label, slot, value):
        args = list(self.new[self.labels[label]].args)
        args[slot] = value
        self.refuse(label, args=tuple(args))

    def test_complete_residual_with_loop_edges_and_shifted_ids(self):
        checked = proof.compare(self.old, self.new, DIM)
        self.assertEqual(checked["join_edges"], 38)
        self.assertEqual(checked["reconstructed_ops"], len(self.old))

    def test_dimension_and_unsigned_guard(self):
        self.operand("query", 1, self.new[self.labels["heap"]].result)
        self.operand("query", 2, n(0))
        self.refuse("width", traits=(1,))
        self.operand("cap", 2, n(0x7fff_ffc8))
        self.operand("floor", 0, n(40))
        self.operand("cut", 1, n(90))
        self.refuse("test", traits=(37,))
        self.refuse("test", traits=(40,))
        self.refuse("gate", traits=(3, 4))

    def test_no_new_address_mask_status_or_modified_fallback(self):
        self.operand("heap", 3, n(1, 1))
        self.operand("offset2", 1, n(40))
        self.operand("vector4", 4, n(15, 2))
        self.operand("vector1", 5, n(16))
        self.refuse("lane7", traits=(4,))
        self.operand("scalar4", 4, n(3, 2))
        self.operand("clamp5", 0, n(39))

    def test_swap_joined_channels_and_mutate_backedge_or_residual(self):
        self.operand("phi2", 0, self.new[self.labels["lane3"]].result)
        self.refuse("phi9", traits=(4, 3, 4))
        self.operand("cast", 0, self.new[self.labels["phi1"]].result)
        self.operand("consumer", 3, self.new[self.labels["phi0"]].result)
        self.refuse("consumer", traits=(0,))
        self.refuse("edge", traits=(3, 2))
        self.operand("iteration", 1, n(0))
        self.refuse("latch", traits=(2, 7))
        self.operand("output", 0, self.new[self.labels["lane4"]].result)

    def test_control_digest_required_even_with_unchanged_filenames(self):
        with patch.object(proof, "manifest", return_value={"unrelated.dxil": "bad"}):
            with self.assertRaisesRegex(ValueError, "control hash"):
                proof.audit(Path("a"), Path("b"))

    def test_wrapped_product_and_first_unsafe_dword(self):
        for size in (0, 4, 88, 91, 92, 4095*4, 4096*4, 0x7fff_ffc4, (1 << 32)-1):
            cut = max(min(size, 0x7fff_ffc4), 91)-91
            for index in (0, 1, 191, 192, (1 << 32)-1, 0x7fff_ffff):
                for base in ((index*84) & 0xffff_ffff, (cut-1) & 0xffff_fffc,
                             (cut+3) & 0xffff_fffc, 0xffff_fffc):
                    self.assertEqual(base < cut, base+92 <= min(size, 0x7fff_ffc4))
                    if base >= cut:
                        continue
                    for bias in range(0, 16, 4):
                        for k in range(4, 80, 4):
                            old = min((base+k) & 0xffff_ffff, 0x7fff_ffc0-bias)+bias
                            self.assertEqual(old, base+bias+k)
                            self.assertLessEqual(old+4, size)


if __name__ == "__main__":
    unittest.main()
