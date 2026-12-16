"""CPU-only counterexamples and placement checks. No archive or native helper."""
from pathlib import Path
import random
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_translation_stream_replay import M, alloc, checkpoint, encode, free
from test_translation_stream_placement import mixed_classes, pinning, remainder
import translation_stream_pairs as pairs


def replay(data, **options):
    with tempfile.TemporaryDirectory() as directory:
        trace = Path(directory) / "synthetic.bin"
        trace.write_bytes(data)
        return pairs.replay(trace, **options)


def single_block(pool, sizes):
    rows = checkpoint(1)
    used = 0
    for k, size in enumerate(sizes, 1):
        rows += alloc(2, k, pool, size*M, 1, used)
        used += size*M
    return encode(rows + checkpoint(3, {pool: (pairs.stream.blocks(pairs.TOP)[pool], used)}))


class StreamPairs(unittest.TestCase):
    def test_independent_first_fit_and_interval_checks(self):
        for bits in range(256):
            for width in range(1, 10):
                mask = (1 << width) - 1
                expected = next((i for i in range(8) if (bits >> i) & mask == mask), None)
                self.assertEqual(pairs.first_run(bits, width), expected)
        self.assertEqual(pairs.first_run(((1 << 256)-1) << 1792, 256), 1792)
        heap = pairs.Heap(1, 12)
        heap.claim(11, 4, 3)
        for at in (-1, 2, 4, 6, 10):
            with self.assertRaisesRegex(ValueError, "overlap or bounds"):
                heap.claim(12, at, 3)
        with self.assertRaisesRegex(ValueError, "retirement"):
            heap.release(12, 4, 3)
        heap.release(11, 4, 3)
        self.assertEqual(heap.free, (1 << 12)-1)

    def test_non_moving_under_fragmentation_and_arbitrary_release(self):
        rng = random.Random(145)
        arena = pairs.Pairs(4)
        owners = {}
        for key in range(1, 221):
            size = rng.randint(65, 256)*pairs.UNIT
            heap, offset = arena.allocate(key, size, pairs.UNIT)
            owners[key] = (4, size, heap, offset)
            if rng.random() < .82:
                old = rng.choice(list(owners))
                _, amount, block, at = owners.pop(old)
                arena.release(old, block, at, amount)
            occupied, n, empty = arena.audit(owners)
            self.assertEqual((occupied, n), (sum(x[1] for x in owners.values()), len(owners)))
            self.assertLessEqual(occupied + empty, arena.capacity)
        for old, (_, amount, block, at) in owners.items():
            arena.release(old, block, at, amount)
        self.assertEqual(arena.audit({}), (0, 0, arena.capacity))
        self.assertEqual(len(arena.heaps), 1)

    def test_original_survivor_losses_are_preserved(self):
        for anchor in [1, 2]:
            r = replay(pinning(anchor=anchor))
            controls = r["versus_models"]
            self.assertEqual(controls["shared_standard"]["reference_bytes"]["final"], 384*M)
            self.assertEqual(controls["matching_classes"]["reference_bytes"]["final"], 192*M)
            self.assertEqual(controls["matching_classes"]["pooled_creations"], 4)
            self.assertEqual(r["event_peak_bytes"], dict(live=384*M, paired=416*M, matching_classes=448*M))
            self.assertEqual(r["paired_capacity_bytes"]["final"], 64*M)
            self.assertEqual(r["paired_class_empty_bytes"]["final"], 32*M)
            self.assertEqual(r["pooled_creations"], 7)
            self.assertEqual(controls["shared_standard"]["higher"], 1)

    def test_non_power_of_two_remainder(self):
        r = replay(remainder())
        self.assertEqual(r["versus_models"]["separate64"]["reference_bytes"]["peak"], 192*M)
        self.assertEqual(r["event_peak_bytes"], dict(live=117*M, paired=117*M, matching_classes=128*M))
        self.assertEqual(r["paired_classes"]["xlarge"]["creations"], 2)
        for width in range(65, 257):
            arena = pairs.Pairs(4)
            fits = arena.budget // width
            for k in range(fits):
                arena.allocate(k+1, width*pairs.UNIT, pairs.UNIT)
            self.assertEqual(arena.capacity, fits*width*pairs.UNIT)
            self.assertEqual(arena.created, 2)

    def test_mixed_growth_and_unavoidable_split_loss(self):
        # 30 + 34 MiB. v1 throws away the last 2 MiB while growing for 4 MiB.
        data = single_block(3, [3]*10 + [4]*8 + [2])
        self.assertEqual(replay(data, round_mixed=True)["event_peak_bytes"]["paired"], 94*M)
        self.assertEqual(replay(data)["event_peak_bytes"]["paired"], 64*M)
        # A retained 15 MiB tail cannot fit another 16 MiB request. The
        # control fits all 127 MiB in one block and wins both peak and count.
        r = replay(single_block(4, [15]+[16]*7))
        self.assertEqual(r["event_peak_bytes"], dict(live=127*M, paired=160*M, matching_classes=128*M))
        self.assertEqual(r["versus_models"]["matching_classes"]["higher"], 1)
        self.assertEqual(r["pooled_creations"], 3)

    def test_churn_loss_and_unsampled_peak_are_visible(self):
        # A third 13 MiB request needs the large half again every cycle.
        rows = checkpoint(1)
        for offset in (0, 3, 6):
            for n in range(3):
                rows += alloc(2+offset, offset+n+1, 4, 13*M, offset+1, n*13*M)
            for n in (2, 1, 0):
                rows += free(3+offset, offset+n+1)
        r = replay(encode(rows + checkpoint(10, {4: (128*M, 0)})))
        self.assertEqual(r["event_peak_bytes"]["paired"], 117*M)
        self.assertEqual(r["paired_capacity_bytes"]["peak"], 26*M)
        self.assertEqual(r["pooled_creations"], 4)
        self.assertEqual(r["versus_models"]["matching_classes"]["pooled_creations"], 1)

    def test_begin_during_release_cannot_reuse_the_retiring_span(self):
        # The driver can reuse offset zero after release begins. The model
        # must charge both pieces until the final retirement event.
        rows = checkpoint(1) + alloc(2, 1, 4, 16*M, 1)
        rows += [(3, 5, 1, 0, 0)] + alloc(4, 2, 4, 16*M, 2)
        rows += alloc(5, 3, 4, 16*M, 2, 16*M) + [(6, 6, 1, 0, 0)]
        r = replay(encode(rows + checkpoint(7, {4: (128*M, 32*M)})))
        self.assertEqual((r["event_peak_bytes"]["live"], r["held"]), (48*M, 2))
        self.assertEqual(r["paired_classes"]["xlarge"]["creations"], 2)

    def test_nominal_class_reconstruction_fixed_pools_and_no_tail(self):
        r = replay(mixed_classes())
        self.assertEqual(r["paired_capacity_bytes"]["final"], (3*32+128+32+20)*M)
        self.assertEqual(r["dedicated_creations"], 1)
        self.assertEqual(r["held"], 6)
        self.assertEqual(r["versus_measured"]["reference_bytes"]["final"], 244*M)
        rows = checkpoint(1)+alloc(2, 1, 0, M, 1)+checkpoint(3, {0: (64*M, M)})
        r = replay(encode(rows, free(4, 1)+alloc(5, 2, 4, 16*M, 2)))
        self.assertEqual((r["held"], r["excluded_tail_rows"]), (1, 5))
        self.assertEqual(r["event_peak_bytes"]["paired"], 32*M)

    def test_reject_ambiguous_lifetime_or_unsupported_alignment(self):
        for rows in [
            [(2, 1, 1, M, pairs.UNIT), (2, 7, 1, 0, 0)]+checkpoint(3),
            [(2, 2049, 1, M, pairs.UNIT)]+alloc(2, 1, 0, M, 1)[1:]+checkpoint(3, {0: (64*M, M)}),
            alloc(2, 1, 0, M, 1, align=4096)+checkpoint(3, {0: (64*M, M)}),
        ]:
            with self.assertRaises(ValueError):
                replay(encode(checkpoint(1)+rows))
        with self.assertRaisesRegex(ValueError, "corrupt"):
            replay(remainder()[:-1])


if __name__ == "__main__":
    unittest.main()
