"""Run with python -IB scripts/native/stream/test_whole_pages.py."""
from pathlib import Path
import random
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import whole_pages as wp
from test_retire_banks import alloc, checkpoint, encode, free, load, mixed_classes, pinning, remainder

M, U = wp.MIB, wp.UNIT


def add(whole, key, size):
    return whole.allocate(key, wp.rb.request_pool(0, size, U), size, U)


class WholeTests(unittest.TestCase):
    def test_exact_boundary_first_and_last_release(self):
        p = wp.Whole()
        self.assertEqual(add(p, 1, 4*M), (1, 0, 64))
        self.assertEqual(add(p, 2, 4*M+U), (-1, 0, 65))
        self.assertEqual(add(p, 3, 16*M), (-2, 0, 256))
        self.assertEqual((p.capacity, p.xl_live), (84*M+U, 20*M+U))
        p.release(1)
        self.assertEqual(p.spare, 1)
        p.release(2)
        p.release(3)
        self.assertEqual((len(p.banks), p.capacity, p.xl_live), (1, 64*M, 0))
        self.assertEqual(add(p, 4, 16*M), (-3, 0, 256))
        with self.assertRaises(ValueError):
            p.release(2)
        self.assertEqual(p.pieces[4], (-3, 0, 256))

    def test_live_whole_bytes_trigger_growth_only_before_next_request(self):
        for size, reserved in [(16*M-U, 64*M), (16*M, 8*M)]:
            p = wp.Whole()
            for key in range(1, 64):
                add(p, key, 16*M)
            add(p, 64, size)
            add(p, 65, 2*M)
            self.assertEqual(p.slots.capacity, reserved)
            self.assertEqual(p.peak, 63*16*M+size+reserved)
            self.assertEqual(p.max_banks, 65)

    def test_reject_ambiguous_classes_excess_and_false_owners(self):
        p = wp.Whole()
        for pool, size, alignment in [(3, 5*M, U), (4, 4*M, U), (4, 8*M-1, U), (4, 8*M, 4096),
                                      (4, 16*M+U, U), (5, 8*M, U), (1, M, U)]:
            with self.assertRaises(ValueError):
                p.allocate(1, pool, size, alignment)
        for key in range(1, 257):
            add(p, key, 5*M)
        with self.assertRaises(ValueError):
            add(p, 1, 3*M)
        with self.assertRaises(ValueError):
            add(p, 257, M)

    def test_unchanged_originals_and_no_mixing(self):
        p, oracle = wp.Whole(), wp.rb.Oracle()
        rng, live = random.Random(314159), {}
        for key in range(1, 1201):
            if live and rng.randrange(100) < 46:
                old = rng.choice(tuple(live))
                oracle.free(old, p.release(old))
                del live[old]
            else:
                size = live[key] = rng.randint(1, 256)*U
                piece = add(p, key, size)
                self.assertEqual(piece[0] < 0, size > 4*M)
                oracle.claim(key, wp.rb.request_pool(0, size, U), size, p.banks[piece[0]], piece)
            oracle.check(p, sum(live.values()))
        self.assertEqual(sum(size for size in live.values() if size > 4*M), p.xl_live)

    def test_hidden_costs_and_regressions_are_included(self):
        # Fixed pools remain physical. A new 8 MiB XL page increases the
        # sample peak here because it could have fit in an existing hole.
        c, _, rows = load(mixed_classes())
        result = wp.analyze(c, rows)
        control, candidate = (result["arms"][n] for n in (wp.rb.CONTROL, wp.NAME))
        self.assertEqual(control["capacity_bytes"]["peak"], 244*M)
        self.assertEqual(candidate["capacity_bytes"]["peak"], 252*M)
        self.assertEqual((candidate["whole_creations"], candidate["eligible_creations"]), (1, 2))
        self.assertEqual(candidate["eligible_created_bytes"], 72*M)
        self.assertFalse(result["decision"]["gates"]["sampled_peak_no_higher"])
        # Nine XL creations are counted even though the byte result is lower.
        c, _, rows = load(remainder())
        result = wp.analyze(c, rows)
        self.assertEqual(result["arms"][wp.NAME]["eligible_creations"], 9)
        self.assertFalse(result["decision"]["gates"]["creations_at_most_twice"])
        self.assertFalse(result["decision"]["advance"])
        c, _, rows = load(pinning())
        result = wp.analyze(c, rows)
        self.assertEqual(result["arms"][wp.NAME]["whole_releases"], 24)
        self.assertEqual(result["arms"][wp.NAME]["capacity_bytes"]["final"], 64*M)

    def test_missing_tail_census_fails(self):
        payload = encode(checkpoint(1)+alloc(2, 1, 4, 8*M, 1)+checkpoint(3, {4: (128*M, 8*M)})+free(4, 1))
        c, _, rows = load(payload)
        with self.assertRaises(ValueError):
            wp.analyze(c, rows)


if __name__ == "__main__":
    unittest.main()
