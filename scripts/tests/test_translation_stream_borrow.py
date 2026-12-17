"""Compact placement input checks and an adverse case for WARP."""
import os
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_translation_stream_high_water import birth, claim, encode as explicit, finish, fresh, request
from test_translation_stream_replay import M, alloc, checkpoint, encode, free
import translation_stream_borrow as borrow


class CompactTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = Path(folder.name) / "test.bin"

    def prepare(self):
        _, _, data = borrow.workload(self.path, flatten_explicit=True)
        return list(borrow.ROW.iter_unpack(borrow.compact(data)))

    def test_flatten_only_unambiguous_explicit_attempts(self):
        rows = fresh(1, 1, size=M) + [request(2, 2*M), claim(2, 1, M), finish(2)]
        rows += [request(3, 8*M), claim(3, 1, 3*M), finish(3)]
        self.path.write_bytes(explicit(checkpoint(1), rows, checkpoint(3, {0: (64*M, 11*M)})))
        with self.assertRaisesRegex(ValueError, "unsupported"):
            borrow.workload(self.path)
        plan = self.prepare()
        self.assertEqual(plan[0], (borrow.MAGIC, 5, 32*M, 0))
        self.assertEqual([r[0] for r in plan[1:]], [8, 1, 4, 5, 8])
        rows = [request(1), birth(1), claim(1, 1), finish(1, 4)] + free(2, 1)
        self.path.write_bytes(explicit(checkpoint(1), rows, checkpoint(3, {0: (64*M, 0)})))
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            self.prepare()
        self.path.write_bytes(explicit(checkpoint(1), [request(1), finish(1, 7)], checkpoint(3)))
        with self.assertRaisesRegex(ValueError, "cancelled"):
            self.prepare()

    def test_uncertain_dedicated_threshold_is_rejected(self):
        rows = checkpoint(1) + alloc(2, 1, 5, 20*M, 0) + checkpoint(3, {}, 20*M)
        self.path.write_bytes(encode(rows))
        with self.assertRaisesRegex(ValueError, "dedicated"):
            self.prepare()
        rows = checkpoint(1) + alloc(2, 1, 1, 33*M, 1) + checkpoint(3, {1: (128*M, 33*M)})
        self.path.write_bytes(encode(rows))
        with self.assertRaisesRegex(ValueError, "incompatible"):
            self.prepare()

    @unittest.skipUnless(os.environ.get("PUFFIN_BORROW_EXE"), "requires WARP compact helper")
    def test_short_xl_allocations_can_leave_three_long_lived_pins(self):
        # Three 31 MiB runs leave exact 1 MiB tails on compact blocks.
        # This lowers the first peak and increases retained capacity.
        rows = checkpoint(1)
        for i in range(3):
            rows += alloc(2, 3*i+1, 4, 16*M, 1, 31*i*M)
            rows += alloc(2, 3*i+2, 4, 15*M, 1, (31*i+16)*M)
            rows += alloc(2, 3*i+3, 0, M, 2, i*M)
        rows += checkpoint(3, {0: (64*M, 3*M), 4: (128*M, 93*M)})
        for key in (1, 2, 4, 5, 7, 8):
            rows += free(4, key)
        rows += checkpoint(5, {0: (64*M, 3*M), 4: (128*M, 0)})
        self.path.write_bytes(encode(rows))
        result = borrow.run(self.path, Path(os.environ["PUFFIN_BORROW_EXE"]))
        gate = result["gates"]["always_denied"]
        self.assertEqual(gate["candidate"]["placements"], 3)
        self.assertEqual(gate["capacity_delta_bytes"]["minimum"], -16*M)
        self.assertEqual(gate["capacity_delta_bytes"]["final"], 48*M)
        self.assertEqual(result["gates"]["deny_from_1GiB"]["candidate"]["probes"], 0)
