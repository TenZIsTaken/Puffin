"""Run with python -IB scripts/native/stream/test_retire_banks.py."""
from hashlib import sha256
from pathlib import Path
import random
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import retire_banks as rb
sys.path.insert(0, str(Path(__file__).resolve().parents[2]/"tests"))
from test_translation_stream_placement import mixed_classes, pinning, remainder
from test_translation_stream_replay import alloc, checkpoint, encode, free

M, U = rb.MIB, rb.UNIT


def load(payload):
    with TemporaryDirectory() as folder:
        path = Path(folder)/"synthetic.bin"
        path.write_bytes(payload)
        return rb.placement.workload(path)


def add(policy, key, size, other=0):
    return policy.allocate(key, rb.request_pool(0, size, U), size, U, other)


class RetireBanks(unittest.TestCase):
    def test_pre_request_threshold_does_not_count_incoming_or_spare(self):
        for name, (aggregate, _) in rb.ARMS.items():
            with self.subTest(name=name):
                policy = rb.Policy(name)
                add(policy, 1, 5*M, rb.HIGH-U)
                self.assertEqual(policy.capacity, 64*M)
                policy.release(1)
                for key in range(2, 6):
                    add(policy, key, 16*M)
                add(policy, 6, 5*M, rb.HIGH-64*M)
                self.assertEqual(policy.capacity, (69 if aggregate else 128)*M)
                # Live eligible bytes alone trigger every arm at 1 GiB.
                policy = rb.Policy(name)
                for key in range(1, 65):
                    add(policy, key, 16*M)
                add(policy, 65, 3*M)
                self.assertEqual(policy.capacity, rb.HIGH+6*M)

    def test_isolated_while_occupied_but_reassignable_after_final_release(self):
        p = rb.Policy(rb.PRIMARY)
        self.assertEqual(add(p, 1, 2*M, rb.HIGH), (1, 0, 32))
        self.assertEqual(add(p, 2, M, rb.HIGH), (2, 0, 16))
        self.assertEqual(add(p, 3, 2*M, rb.HIGH), (1, 32, 32))
        p.release(1)
        self.assertEqual(add(p, 4, M, rb.HIGH), (2, 16, 16))
        p.release(3)
        self.assertEqual(p.spare, 1)
        self.assertEqual(add(p, 5, M, rb.HIGH), (1, 0, 16))
        self.assertIsNone(p.spare)
        for key in (2, 4, 5):
            p.release(key)
        self.assertEqual((p.spare, tuple(p.banks), p.capacity), (2, (2,), 8*M))
        with self.assertRaises(ValueError):
            p.release(1)

    def test_adverse_class_split_and_extra_growth(self):
        # One mixed pressure bank is enough, isolation forces two.
        for name, (_, isolate) in rb.ARMS.items():
            p = rb.Policy(name)
            for key, size in enumerate([16]*64+[2, 1], 1):
                add(p, key, size*M)
            self.assertEqual(p.capacity, rb.HIGH+(16 if isolate else 8)*M)
        # Counting other classes can buy 13 additional heaps instead of 1.
        for name, (aggregate, _) in rb.ARMS.items():
            p = rb.Policy(name)
            for key, size in enumerate([5]*12+[3], 1):
                add(p, key, size*M, rb.HIGH)
            self.assertEqual((p.capacity, p.serial), (66*M, 13) if aggregate else (64*M, 1))

    def test_bounds_no_fallback_or_transplant(self):
        p = rb.Policy(rb.PRIMARY)
        for pool, size, alignment in [(1, M, U), (2, U, 4096), (5, 16*M, U), (3, M, U),
                                      (0, 0, U), (4, 17*M, U), (0, M-1, U), (0, M, 4096)]:
            with self.assertRaises(ValueError):
                p.allocate(1, pool, size, alignment, 1)
        for key in range(1, 257):
            add(p, key, 16*M, rb.HIGH)
        self.assertEqual((p.max_banks, p.capacity), (256, 4096*M))
        with self.assertRaises(ValueError):
            add(p, 257, U, rb.HIGH)
        with self.assertRaises(ValueError):
            add(p, 1, M, rb.HIGH)
        p.release(55)
        self.assertEqual(add(p, 257, 16*M, rb.HIGH), (55, 0, 256))

    def test_adversarial_ownership_and_free_space_mutations(self):
        p, oracle = rb.Policy(rb.PRIMARY), rb.Oracle()
        piece = add(p, 1, M)
        oracle.claim(1, 0, M, p.banks[1], piece)
        oracle.check(p, M)
        with self.assertRaises(ValueError):
            oracle.claim(2, 0, M, p.banks[1], piece)
        p.pieces[1] = 1, 1, 16
        with self.assertRaises(ValueError):
            oracle.check(p, M)
        p.pieces[1] = piece
        p.banks[1].free[0] = 15, 1024
        with self.assertRaises(ValueError):
            oracle.check(p, M)
        with self.assertRaises(ValueError):
            oracle.free(1, (1, 1, 16))

    def test_randomized_claims_no_lifetime_shortening(self):
        for name in rb.ARMS:
            rng = random.Random(927852)
            p, oracle = rb.Policy(name), rb.Oracle()
            live = {}
            for key in range(1, 1001):
                if live and rng.randrange(100) < 44:
                    old = rng.choice(tuple(live))
                    oracle.free(old, p.release(old))
                    live.pop(old)
                else:
                    live[key] = size = rng.randint(1, 256)*U
                    piece = add(p, key, size, rb.HIGH//2)
                    oracle.claim(key, rb.request_pool(0, size, U), size, p.banks[piece[0]], piece)
                oracle.check(p, sum(live.values()))
            for key in live:
                oracle.free(key, p.release(key))
            self.assertEqual(oracle.check(p, 0), (p.capacity, 0, p.capacity, 0, 0))

    def test_control_census_and_fixed_accounting(self):
        for data, total, fixed in [(mixed_classes(), 244, 180), (remainder(), 192, 0),
                                   (pinning(), 384, 0)]:
            capture, digest, rows = load(data)
            result = rb.analyze(capture, rows)
            self.assertEqual(result["fixed_capacity_bytes"]["final"], fixed*M)
            self.assertFalse(result["decision"]["advance"])
            for arm in result["arms"].values():
                self.assertEqual(arm["capacity_bytes"]["final"], total*M)
            a = result["arms"][rb.CONTROL]
            receipt = dict(sha256=digest, input_sha256=sha256(rows).hexdigest(),
                           checkpoints=len(capture.samples), excluded_tail_rows=0,
                           policy="eligible_64k_v1", high_water_bytes=rb.HIGH,
                           warp=dict(arms={rb.CONTROL: a.copy()}))
            rb.verify(a, receipt, digest, rows, len(capture.samples))
            for field in ("placement_fingerprint", "eligible_holes_bytes", "eligible_creations"):
                receipt["warp"]["arms"][rb.CONTROL] = a | {field: "mutation"}
                with self.assertRaises(ValueError):
                    rb.verify(a, receipt, digest, rows, len(capture.samples))

    def test_unobserved_tail_is_rejected(self):
        payload = encode(checkpoint(1)+alloc(2, 1, 0, M, 1)+checkpoint(3, {0: (64*M, M)})+free(4, 1))
        capture, _, rows = load(payload)
        with self.assertRaises(ValueError):
            rb.analyze(capture, rows)

    def test_gates_use_elapsed_duration_and_retain_losses(self):
        samples = [(1,), (2,), (6,)]
        a = dict(eligible_event_peak_bytes=128*M, eligible_creations=2, eligible_heap_probes=4)
        reports = {rb.CONTROL: a, rb.PRIMARY: a.copy()}
        capacities = {rb.CONTROL: [80*M, 128*M, 96*M], rb.PRIMARY: [80*M, 88*M, 96*M]}
        self.assertTrue(rb.decision(samples, capacities, reports)["advance"])
        capacities[rb.PRIMARY][1] += 1
        self.assertFalse(rb.decision(samples, capacities, reports)["advance"])
        capacities[rb.PRIMARY][1] -= 1
        for field, value in a.items():
            reports[rb.PRIMARY] = a | {field: 2*value+1}
            self.assertFalse(rb.decision(samples, capacities, reports)["advance"])
        self.assertEqual(rb.adverse([4, 4, 6, 3, 4], [3]*5), [[1, 2, 1], [3, 3, 3], [5, 5, 1]])


if __name__ == "__main__":
    unittest.main()
