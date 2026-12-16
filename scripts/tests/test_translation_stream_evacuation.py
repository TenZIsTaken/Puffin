"""Synthetic placement certificates. No game, D3D12 or local captures."""
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_translation_stream_replay import M, alloc, checkpoint, encode, free
import translation_stream_evacuation as evac


def run(data):
    with tempfile.TemporaryDirectory() as root:
        path = Path(root)/"capture.bin"
        path.write_bytes(data)
        return evac.report(path)


def fixture(extra=(), final=64, spares=0):
    # Fourteen pieces leave a contiguous 8 MiB hole in heap 1.
    # Two 4 MiB donors fit exactly until a later reservation occupies it.
    rows = checkpoint(1)
    for i in range(14):
        rows += alloc(2, i+1, 3, 4*M, 1, 4*M*i)
    rows += alloc(2, 15, 3, 4*M, 2) + alloc(2, 16, 3, 4*M, 3)
    cap = (3+spares)*64*M
    rows += checkpoint(4_000_000, {3: (cap, 64*M)})
    rows += list(extra)
    rows += checkpoint(64_000_000, {3: (cap, final*M)})
    return rows


def piece(k, heap, start, size, begin=1, end=1000):
    return evac.Lease(k, 3, size*M, 65536, begin, heap, start*M, end)


class Evacuation(unittest.TestCase):
    def test_physical_census_and_allocator_retention(self):
        result = run(encode(fixture()))
        self.assertEqual(result["permission_proven_bytes"], 0)
        c = result["cuts"]["last_minute"]
        self.assertEqual(c["remaining_observation_us"], 60_000_000)
        self.assertEqual(c["occupied_block_savings_ceiling_bytes"], 128*M)
        self.assertEqual(c["snapshot"], c["reserved_through_final"])
        plan = c["reserved_through_final"]
        self.assertEqual(plan["emptied_bytes"], 128*M)
        self.assertEqual(plan["after_one_spare_bytes"], 64*M)
        self.assertEqual(plan["duplicate_allocation_bytes"], 8*M)
        self.assertEqual(plan["pools"]["large"]["one_look_in_pool"]["calm"],
                         dict(after_one_spare_bytes=64*M, donors=2,
                              duplicate_allocation_bytes=8*M, allocations=2))
        spare = run(encode(fixture(spares=1)))["cuts"]["final"]["snapshot"]
        self.assertEqual(spare["after_one_spare_bytes"], 128*M)

    def test_future_placements_remain_reserved_even_if_they_retire(self):
        extra = alloc(5_000_000, 17, 3, 4*M, 1, 56*M) + free(6_000_000, 17)
        c = run(encode(fixture(extra)))["cuts"]["last_minute"]
        self.assertEqual(c["snapshot"]["emptied_bytes"], 128*M)
        reserved = c["reserved_through_final"]
        self.assertEqual(reserved["emptied_bytes"], 64*M)
        self.assertEqual(reserved["after_one_spare_bytes"], 0)
        self.assertIsNone(reserved["pools"]["large"]["one_look_in_pool"]["pressure"])
        self.assertEqual(reserved["only_pools_returning_capacity_with_a_spare"]["allocations"], 0)

    def test_no_reusing_donor_or_sink_that_will_disappear(self):
        late = alloc(7_000_000, 17, 3, 4*M, 2, 4*M)
        c = run(encode(fixture(late, final=68)))["cuts"]["last_minute"]
        self.assertEqual(c["reserved_through_final"]["pools"]["large"]["donors"], 1)
        leases = [piece(1, 1, 0, 40, end=4), piece(2, 2, 0, 3)]
        pool = evac.Pool(3, 64*M, leases, 3, 12)
        self.assertEqual(len(pool.plan(False, 500)[0]), 1)
        self.assertEqual(pool.plan(True, 500)[0], [])

    def test_sparse_sink_must_be_strictly_denser_and_excluded_from_donations(self):
        pool = evac.Pool(3, 64*M, [piece(1, 1, 0, 25), piece(2, 2, 0, 18), piece(3, 3, 0, 10)], 2, 9)
        moves, _ = pool.plan(True, 500)
        self.assertEqual([(p.heap, dest) for p, dest, _ in moves], [(2, 1), (3, 1)])
        self.assertEqual(pool.plan(True, 500, True)[0], [])
        with self.assertRaisesRegex(ValueError, "sparse recipient"):
            pool.verify(moves, True, 500, True)
        equal = evac.Pool(3, 64*M, [piece(1, 1, 0, 21), piece(2, 2, 0, 21)], 2, 9)
        self.assertEqual(equal.plan(False, 500)[0], [])

    def test_fragmented_bytes_cannot_be_combined_or_partially_credited(self):
        # A single 4 MiB span plus twelve 1 MiB gaps. Only one of two
        # 4 MiB donor allocations can be placed.
        rows = [piece(i+1, 1, i*5, 4) for i in range(12)]
        rows += [piece(13, 2, 0, 4), piece(14, 2, 4, 4)]
        pool = evac.Pool(3, 64*M, rows, 2, 9)
        self.assertEqual(pool.maximum, 1)
        self.assertEqual(pool.plan(False, 500)[0], [])
        pool = evac.Pool(3, 64*M, rows[:-2]+[rows[-1]], 2, 9)
        with patch.object(evac, "MAX_SPAN_TESTS", 0):
            moves, search = pool.plan(True, 500)
            self.assertFalse(moves)
            self.assertTrue(search["limited"])

    def test_independent_bitmap_rejects_unsafe_offsets_and_incomplete_ownership(self):
        a, b = piece(1, 2, 0, 2), piece(2, 2, 2, 2)
        pool = evac.Pool(3, 64*M, [a, b, piece(3, 1, 0, 32), piece(4, 1, 56, 2, begin=4)], 3, 8)
        moves = [(a, 1, 32*M), (b, 1, 34*M)]
        pool.verify(moves, True, 500)
        for bad in [
            [moves[0]], [moves[0]]*2, [(a, 1, 33*M), moves[1]],
            [(a, 1, 56*M), moves[1]], [(a, 1, 63*M), moves[1]],
            [(a, 1, 1), moves[1]], [(a, 2, 6*M), moves[1]],
            [(a, 1, 8*M), moves[1]], [(a, 999, 32*M), moves[1]],
            [(piece(1, 2, 0, 2), 1, 32*M), moves[1]],
        ]:
            with self.assertRaises(ValueError):
                pool.verify(bad, True, 500)

    def test_only_complete_donors_within_slice_caps(self):
        placements = [(piece(i, 1+i//2, 0, 3), 7, 0) for i in range(6)]
        self.assertIsNone(evac.one_look(64*M, False, placements, 11*M, 10))
        self.assertIsNone(evac.one_look(64*M, False, placements, 20*M, 3))
        chosen = evac.one_look(64*M, False, placements, 12*M, 4)
        self.assertEqual(chosen["after_one_spare_bytes"], 64*M)
        self.assertEqual(chosen["allocations"], 4)
        self.assertEqual(evac.batches(placements, 12*M, 2), 3)
        self.assertIsNone(evac.batches(placements, 2*M, 20))

    def test_cancelled_relocated_failed_or_torn_work_refused(self):
        bad = [
            [(2, 1, 1, M, 65536), (2, 7, 1, 0, 0)],
            [(2, 2049, 1, M, 65536)]+alloc(2, 1, 0, M, 1)[1:]+free(3, 1),
            alloc(2, 1, 0, M, 1)[:-1]+[(2, 4, 1, 0, 0)]+free(3, 1),
            alloc(2, 1, 0, M, 1, align=4096)+free(3, 1),
        ]
        for rows in bad:
            with self.assertRaises(ValueError):
                run(encode(checkpoint(1)+rows+checkpoint(4)))
        with self.assertRaisesRegex(ValueError, "corrupt"):
            run(encode(fixture())[:-1])

    def test_tail_after_last_good_census_never_changes_the_plan(self):
        baseline = run(encode(fixture()))
        next_claim = alloc(70_000_000, 17, 3, 4*M, 1, 56*M)
        altered = run(encode(fixture(), free(65_000_000, 15)+next_claim))
        self.assertEqual(altered["excluded_tail_rows"], 5)
        self.assertEqual(altered["cuts"], baseline["cuts"])


if __name__ == "__main__":
    unittest.main()
