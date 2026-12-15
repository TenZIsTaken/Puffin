from pathlib import Path
import random
import struct
import sys
import tempfile
import unittest
from zlib import crc32

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_stream_replay as r


M = r.MIB


def checkpoint(t, pairs=None, dedicated=0):
    data = [(pairs or {}).get(i, (0, 0)) for i in range(5)]
    data.append(tuple(sum(v) + dedicated for v in zip(*data)))
    return [(t, 8, i, a, b) for i, (a, b) in enumerate(data)]


def alloc(t, i, pool, size, heap, at=0, align=65536):
    return [(t, 1 + (pool << 8), i, size, align), (t, 2, i, heap, at), (t, 3, i, 0, 0)]


def free(t, i):
    return [(t, op, i, 0, 0) for op in (5, 6)]


def encode(*batches):
    data = struct.pack("<8sQQ", b"PFSTRM01", 128 * M, 100)
    checksum = crc32(data)
    for i, rows in enumerate(batches):
        payload = b"".join(struct.pack("<QIIQQ", *row) for row in rows)
        header = struct.pack("<II", i, len(payload))
        checksum = crc32(header + payload, checksum)
        data += header + struct.pack("<I", checksum) + payload
    return data


def read(data):
    with tempfile.TemporaryDirectory() as folder:
        path = Path(folder) / "capture.bin"
        path.write_bytes(data)
        return r.load(path)


class StreamReplayTests(unittest.TestCase):
    def test_anonymous_physical_occupancy_and_separate_held_blocks(self):
        one = alloc(1, 1, 0, M, 1) + alloc(2, 2, 2, 4096, 2, align=4096)
        one += alloc(3, 3, 5, 4 * M, 0) + checkpoint(4, {0: (64*M, M), 2: (32*M, 4096)}, 4*M)
        two = free(5, 1) + checkpoint(6, {0: (64*M, 0), 2: (32*M, 4096)}, 4*M)
        # A clean packet after the final sample has no validated census.
        c, digest = read(encode(one, two, free(7, 2)))
        result = r.report(c, digest)
        self.assertEqual(result["measured_bytes"]["capacity"]["time_mean"], 100*M)
        self.assertEqual(result["measured_bytes"]["holes"]["final"], 32*M - 4096)
        self.assertEqual(result["measured_bytes"]["empty_blocks"]["final"], 64*M)
        self.assertEqual(result["pools"]["medium"]["final_empty_bytes"], 64*M)
        self.assertEqual(result["pools"]["small4k"]["final_hole_bytes"], 32*M - 4096)
        self.assertEqual(result["modeled_layouts"]["32MiB_no_spare"]["bytes"]["final"], 12*M)
        self.assertEqual(result["totals_to_end"]["held"], 2)
        self.assertEqual(result["uncheckpointed_tail_events"], 2)
        for kwargs in ({"end_us": 7}, {"start_us": 6}):
            with self.assertRaises(ValueError):
                r.report(c, digest, **kwargs)

    def test_measured_layer_rejects_overlaps_bounds_and_alignment(self):
        one = alloc(1, 1, 0, M, 1)
        for second in (alloc(2, 2, 0, M, 1), alloc(2, 2, 0, M, 1, M+1),
                       alloc(2, 2, 0, M, 1, 64*M), alloc(2, 2, 1, M, 1, M)):
            with self.assertRaisesRegex(ValueError, "overlap|claim|bounds"):
                read(encode(one + second))

    def test_checkpoint_and_counter_errors(self):
        one = alloc(1, 1, 0, M, 1)
        for ending in (checkpoint(3), checkpoint(3, {0: (M, M)}),
                       free(2, 1) + free(3, 1), [(2, 9, 0, 0, 0)], [(2, 7, 1, 0, 0)],
                       [(2, 5, 1, 0, 0)] + checkpoint(3)):
            with self.assertRaisesRegex(ValueError, "pool|retired|overflow|cancellation|torn"):
                read(encode(one + ending))
        with self.assertRaisesRegex(ValueError, "totals"):
            read(encode(checkpoint(1)[:-1] + [(1, 8, 5, M, 0)]))

    def test_fixed_per_class_policy_and_growth_lower_bound(self):
        c = r.Capture(128*M, 100, [20, 64, 4, 12, 48])
        for row in checkpoint(1) + alloc(2, 1, 3, 3*M, 1) + checkpoint(3, {3: (64*M, 3*M)}):
            c.consume(*row)
        result = r.report(c, "fixture")
        self.assertEqual(result["pools"]["large"]["minimum_new_blocks_in_window"], 1)
        self.assertEqual(result["modeled_layouts"]["custom"]["bytes"]["final"], 12*M)
        with self.assertRaises(ValueError):
            r.Capture(128*M, 100, [1] * 5)

    def test_failed_4k_trial_and_retire_while_another_allocation_starts(self):
        trial = alloc(1, 1, 2, 4096, 1, align=4096)[:-1] + [(1, 4, 1, 0, 0)] + free(1, 1)
        rows = trial + alloc(2, 2, 0, M, 2) + checkpoint(3, {0: (64*M, M)})
        rows += [(4, 5, 2, 0, 0)] + alloc(5, 3, 0, M, 3) + [(5, 6, 2, 0, 0)]
        rows += [(5, 2049, 4, M, 65536), (5, 7, 4, 0, 0)] + checkpoint(6, {0: (64*M, M)})
        result = r.report(*read(encode(rows)))
        counts = result["totals_to_end"]
        self.assertEqual((counts["cancelled"], counts["relocation_attempts"], counts["placement_failures"]), (1, 1, 1))

    def test_corruption_sequence_and_truncation(self):
        data = encode(checkpoint(2), checkpoint(4))
        for altered in (data[:-1], data[:-3] + b"bad", data[:24] + data[24:36+192] + data[24:],
                        data+b"\0", b"bad"+data[3:]):
            with self.assertRaises(ValueError):
                read(altered)

    def test_coalescing_alignment_and_held_spare(self):
        arena = r.Arena(M, 1)
        self.assertEqual(arena.allocate(4096, 4096), (1, 0))
        self.assertEqual(arena.allocate(65536, 65536), (1, 65536))
        arena.release(1, 0, 4096)
        arena.release(1, 65536, 65536)
        self.assertEqual(arena.holes, [(M, 1, 0)])
        self.assertEqual(arena.allocate(M, 4096), (1, 0))
        self.assertEqual(arena.created, 1)

    def test_randomized_replay_checks_each_occupancy_and_full_retirement(self):
        rng = random.Random(1234)
        plan = r.Plan((2*M,)*5, spare=0, merge=True)
        live = {}
        for i in range(2000):
            if live and rng.random() < .48:
                key = rng.choice(list(live))
                plan.release(key, live.pop(key))
            else:
                align = rng.choice([4096, 65536])
                live[i] = rng.randint(1, 16) * align
                plan.allocate(i, rng.randrange(5), live[i], align)
            plan.sample(sum(live.values()))
        for key, size in live.items():
            plan.release(key, size)
        self.assertEqual(plan.sample(0)[0], 0)
        self.assertFalse(plan.occupied)


if __name__ == "__main__":
    unittest.main()
