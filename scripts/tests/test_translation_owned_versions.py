from itertools import combinations, product
from pathlib import Path
import random
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from translation_owned_versions import Policy, UploadModel, changed_runs, synthetic


class FullCopies:
    """Unbounded chronological oracle. No page comparison or deduplication."""

    def __init__(self):
        self.memory = {}
        self.events = []
        self.cut = None

    def capture(self, key, data):
        first = key not in self.memory
        if first:
            self.memory[key] = bytearray([0xCC] * (key.size + key.clear_tail))
        payload = bytes(key.size) if data is None else bytes(data)
        self.events.append((key, payload + (bytes(key.clear_tail) if first else b"")))

    def detach(self):
        self.cut, self.events = self.events, []

    def publish(self):
        for key, data in self.cut:
            self.memory[key][:len(data)] = data
        self.cut = None


def apply(memory, flight):
    end = {}
    for key, start, data in flight.copies:
        assert data and start >= end.get(key, 0) and start + len(data) <= len(memory[key])
        end[key] = start + len(data)
        memory[key][start:end[key]] = data


def finish(model):
    model.cut()
    return model.publish()


class RunsTest(unittest.TestCase):
    def test_all_small_partitions(self):
        # Enumerate every segmentation of the differing indices, independently
        # of the production candidate's ranked gap selection.
        for mask in product((0, 1), repeat=8):
            changed = [i for i, bit in enumerate(mask) if bit]
            for limit, penalty in product((1, 2, 4), (0, 1, 3)):
                policy = Policy(quantum=1, max_copies=limit, cost_per_copy=penalty)
                result = changed_runs(bytes(8), bytes(mask), policy)
                self.assertLessEqual(len(result), limit)
                self.assertTrue(all(any(a <= i < b for a, b in result) for i in changed))
                cost = sum(b - a + penalty for a, b in result)
                if not changed:
                    self.assertEqual(cost, 0)
                    continue
                best = float("inf")
                for n in range(min(limit, len(changed))):
                    for cuts in combinations(range(1, len(changed)), n):
                        edges = (0, *cuts, len(changed))
                        total = sum(changed[b - 1] - changed[a] + 1 + penalty
                                    for a, b in zip(edges, edges[1:]))
                        best = min(best, total)
                self.assertEqual(cost, best)

    def test_nonmultiple_tail_and_ties(self):
        prior = b"abcdefghij" + bytes(6)
        policy = Policy(quantum=3, cost_per_copy=0)
        self.assertEqual(changed_runs(prior, b"abXdefghiY", policy), ((0, 3), (9, 10)))
        tie = Policy(quantum=3, cost_per_copy=6)
        self.assertEqual(changed_runs(prior, b"abXdefghiY", tie), ((0, 10),))
        with self.assertRaises(ValueError):
            changed_runs(b"a", b"longer", policy)


class VersionsTest(unittest.TestCase):
    def test_unchanged_still_owes_wait_and_retirement(self):
        model = UploadModel()
        key = model.allocate(0, "Object", 4, certified=True)
        source = bytearray(b"test")
        model.capture(key, source)
        model.cut()
        source[:] = b"next"
        model.capture(key, b"test")
        first = model.publish()
        second = finish(model)
        self.assertEqual(first.copies, ((key, 0, b"test"),))
        self.assertEqual(second.copies, ())
        self.assertEqual(second.wait_for, first.wait_for)
        self.assertIn(key, second.holds)
        model.release(key)
        with self.assertRaises(ValueError):
            model.retire(2, 0)
        model.retire(1, 1)
        self.assertEqual(list(model.flights), [2])
        for stale in (0, 2):
            with self.assertRaises(ValueError):
                model.retire(1, stale)
        model.retire(2, 1)
        self.assertFalse(model.flights)
        self.assertEqual(model.cache_bytes, 0)

    def test_repeated_closes_and_recycled_suffix_in_both_lanes(self):
        for budget in (0, 64):
            model = UploadModel(Policy(budget=budget))
            key = model.allocate(0, "Object", 5, clear_tail=3, certified=True)
            with self.assertRaises(ValueError):
                model.capture(key, memoryview(bytes(10)).cast("H"))
            model.capture(key, b"first")
            model.capture(key, b"later")
            result = finish(model)
            self.assertEqual(result.copies, ((key, 0, b"later" + bytes(3)),))
            self.assertEqual(result.counts.snapshot_bytes, 13)
            self.assertEqual(result.counts.reserved_bytes, 8)
            self.assertEqual(result.counts.staged_bytes, 8 if budget else 13)
            model.capture(key, None)
            self.assertEqual(finish(model).copies, ((key, 0, bytes(5)),))
            self.assertEqual(result.copies[0][2], b"later" + bytes(3))

    def test_refusal_then_revoke_and_same_slot_reuse(self):
        model = UploadModel()
        old = model.allocate(4, "Object", 3, certified=True)
        model.capture(old, b"abc")
        finish(model)
        model.capture(old, b"abc")
        model.cut()
        self.assertIsNone(model.publish(accepted=False))
        self.assertEqual(model.published, 1)
        with self.assertRaises(ValueError):
            model.cut()
        model.release(old)
        key = model.allocate(4, "Object", 3, certified=True)
        model.capture(key, b"abc")
        with self.assertRaises(ValueError):
            model.capture(old, b"bad")
        self.assertEqual(model.publish().copies, ((old, 0, b"abc"),))
        self.assertEqual(finish(model).copies, ((key, 0, b"abc"),))
        model.capture(key, b"abc")
        model.cut()
        model.revoke(key)
        self.assertEqual(model.publish().copies, ((key, 0, b"abc"),))

    def test_taken_restores_even_an_identical_cpu_image(self):
        model = UploadModel()
        key = model.allocate(0, "Taken", 8)
        device = {key: bytearray(8)}
        for _ in range(2):
            model.capture(key, b"cpu data")
            result = finish(model)
            self.assertEqual(result.counts.compared_bytes, 0)
            apply(device, result)
            self.assertEqual(device[key], b"cpu data")
            device[key][:] = b"gpu data"
        with self.assertRaises(ValueError):
            model.allocate(1, "Taken", 4, certified=True)

    def test_budget_drops_prior_and_never_reuses_eager_or_evicted_image(self):
        model = UploadModel(Policy(budget=8, entries=2))
        a, b = [model.allocate(i, "Object", 4, certified=True) for i in range(2)]
        model.capture(a, b"old!")
        finish(model)
        model.capture(a, b"old!")
        model.cut()
        model.capture(b, b"also")  # evicts the immutable prior of a
        self.assertEqual(model.publish().counts.emitted_bytes, 4)
        model.capture(a, b"new!")
        self.assertEqual(finish(model).counts.emitted_bytes, 8)
        model.capture(a, b"old!")
        self.assertEqual(finish(model).copies, ((a, 0, b"old!"),))
        self.assertLessEqual(model.high_water, 8)
        for key in (a, b):
            model.release(key)
        self.assertEqual(model.cache_bytes, 0)

    def test_detached_and_pending_share_one_cap(self):
        model = UploadModel(Policy(budget=4, entries=1))
        key = model.allocate(1, "Object", 4, certified=True)
        model.capture(key, b"old!")
        model.cut()
        model.capture(key, b"new!")  # no space while the first is detached
        self.assertEqual(model.publish().counts.cached_capture_bytes, 4)
        result = finish(model)
        self.assertEqual(result.counts.cached_capture_bytes, 0)
        self.assertEqual(model.cache_bytes, 0)
        model.capture(key, b"old!")
        self.assertEqual(finish(model).copies, ((key, 0, b"old!"),))

    def test_differential_visibility_at_every_drain(self):
        rng = random.Random(20261215)
        for budget in (0, 91, 4096):
            policy = Policy(budget=budget, entries=15, quantum=3, max_copies=4, cost_per_copy=2)
            model, oracle, device = UploadModel(policy), FullCopies(), {}
            live, values, writable = {}, {}, set()

            def event():
                slot = rng.randrange(5)
                if slot not in live:
                    kind = rng.choice(("Object", "Object", "Taken"))
                    size = rng.randint(1, 43)
                    tail = rng.randrange(11) if kind == "Object" else 0
                    key = model.allocate(slot, kind, size, clear_tail=tail, certified=kind == "Object")
                    live[slot] = key
                    values[key] = bytearray(rng.randbytes(size))
                    if kind == "Taken":
                        writable.add(key)
                key = live[slot]
                choice = rng.randrange(12)
                if choice == 0 and key in device:
                    model.release(key)
                    del live[slot]
                    return
                if choice == 1 and key in device:
                    model.revoke(key)
                    writable.add(key)
                if key in writable and choice <= 2 and key in device:
                    # A GPU write before this drain can invalidate CPU equality.
                    index = rng.randrange(key.size)
                    device[key][index] ^= 0xFF
                    oracle.memory[key][index] ^= 0xFF
                    return
                data = values[key]
                if choice >= 8:
                    data[rng.randrange(key.size)] ^= 0xFF
                payload = None if choice == 4 else data
                model.capture(key, payload)
                oracle.capture(key, payload)
                device.setdefault(key, bytearray([0xCC] * (key.size + key.clear_tail)))
                self.assertLessEqual(model.cache_bytes, budget)

            for _ in range(240):
                for _ in range(rng.randrange(10)):
                    event()
                model.cut()
                oracle.detach()
                for _ in range(rng.randrange(5)):
                    event()
                flight = model.publish()
                apply(device, flight)
                oracle.publish()
                self.assertEqual(device, oracle.memory)
                self.assertLessEqual(flight.counts.emitted_bytes, flight.counts.original_emitted_bytes)
                self.assertLessEqual(flight.counts.staged_bytes, flight.counts.snapshot_bytes)
                self.assertLessEqual(model.high_water, policy.budget)
                model.retire(max(0, flight.number - 3), flight.wait_for)
            model.cut()
            oracle.detach()
            flight = model.publish()
            apply(device, flight)
            oracle.publish()
            self.assertEqual(device, oracle.memory)
            model.retire(flight.number, flight.wait_for)
            for key in live.values():
                model.release(key)
            self.assertEqual(model.cache_bytes, 0)

    def test_synthetic_controls(self):
        cases = {row["pattern"]: row for row in synthetic()}
        self.assertEqual(cases["unchanged"]["emitted_bytes"], 0)
        self.assertEqual(cases["one_block"]["emitted_bytes"], 4096)
        for kind in ("dense", "taken", "revoked"):
            self.assertEqual(cases[kind]["emitted_bytes"], 256 << 10)


if __name__ == "__main__":
    unittest.main()
