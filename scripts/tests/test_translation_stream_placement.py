"""Deterministic placements, including a fragmentation counterexample."""
from pathlib import Path
import os
import sys
import tempfile
import unittest
from zlib import crc32

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from test_translation_stream_replay import M, alloc, free, checkpoint, encode
import translation_stream_placement as placement
import translation_stream_replay as stream


def pinning(repetitions=6, anchor=1):
    # Churn 62 or 63 MiB before a persistent 2 or 1 MiB per mixed block.
    # Source is a valid allocation schedule in separate 128/64 MiB blocks.
    rows = checkpoint(1)
    short = []
    stable = 0 if anchor == 1 else 3
    for i in range(repetitions):
        for j, size in enumerate([16, 16, 16, 16-anchor]):
            key = 5*i + j+1
            short.append(key)
            rows += alloc(2, key, 4, size*M, 1 if i < 2 else 2+i//2, (64*(i%2)+16*j)*M)
        rows += alloc(2, 5*i+5, stable, anchor*M, 2, i*anchor*M)
    rows += checkpoint(3, {stable: (64*M, anchor*repetitions*M),
                           4: (128*M*((repetitions+1)//2), (64-anchor)*M*repetitions)})
    for key in short:
        rows += free(4, key)
    return encode(rows + checkpoint(5, {stable: (64*M, anchor*repetitions*M), 4: (128*M, 0)}))


def remainder():
    # 4 x 13 MiB fits a 64 MiB block. A ninth texture fits the 128 MiB
    # control block but forces a third smaller block.
    rows = checkpoint(1)
    for i in range(9):
        rows += alloc(2, i+1, 4, 13*M, 1, i*13*M)
    return encode(rows + checkpoint(3, {4: (128*M, 117*M)}))


def mixed_classes():
    # A unified trace records physical pool 0. Replay must recover the
    # nominal medium, large and extra-large classes from the sizes.
    rows = checkpoint(1)
    rows += alloc(2, 1, 0, M, 1)
    rows += alloc(2, 2, 0, 2*M, 1, M)
    rows += alloc(2, 3, 0, 8*M, 1, 3*M)
    rows += alloc(2, 4, 1, 4*M, 2)
    rows += alloc(2, 5, 2, 4096, 3, align=4096)
    rows += alloc(2, 6, 5, 20*M, 0)
    rows += checkpoint(3, {0: (64*M, 11*M), 1: (128*M, 4*M), 2: (32*M, 4096)}, 20*M)
    return encode(rows)


class TestPlacement(unittest.TestCase):
    def workload(self, data):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)/"test.bin"
            path.write_bytes(data)
            return placement.workload(path)

    def test_physical_pool_and_dedicated_charges(self):
        c, _, binary = self.workload(mixed_classes())
        rows = list(placement.ROW.iter_unpack(binary))
        self.assertEqual(rows[0], (placement.MAGIC, 8, 128*M, 0))
        self.assertEqual([r[0] for r in rows[1:]], [8, 1, 4, 5, 2, 3, 6, 8])
        v = c.samples[-1][5]
        self.assertEqual(v["matching_classes"], (436*M, 5, 1))
        self.assertEqual(v["shared_standard"], (244*M, 3, 1))
        self.assertEqual(v["shared_large"], (308*M, 4, 1))
        self.assertEqual(v["separate64"], (372*M, 5, 1))

    def test_reduced_xl_is_explicit_and_changes_only_physical_layout(self):
        raw = bytearray(encode(checkpoint(1) + alloc(2, 1, 4, 8*M, 1)
                               + checkpoint(3, {4: (64*M, 8*M)})))
        with self.assertRaises(ValueError):
            self.workload(raw)
        raw[:8] = b"PFSTRM02"
        with self.assertRaises(ValueError):
            self.workload(raw)
        raw[32:36] = crc32(raw[:32]+raw[36:]).to_bytes(4, "little")
        c, _, _ = self.workload(raw)
        self.assertEqual(c.sizes[4], 64*M)
        self.assertEqual(c.samples[-1][5]["matching_classes"][0], 128*M)
        self.assertEqual(c.samples[-1][5]["separate64"][0], 64*M)
        with self.assertRaises(ValueError):
            stream.Capture(32*M, 1, separate_xl=True)

    def test_short_allocations_can_pin_mixed_heaps(self):
        c, _, _ = self.workload(pinning())
        self.assertEqual(c.samples[-1][2], 6*M)
        self.assertEqual(c.samples[-1][5]["matching_classes"][0], 192*M)
        self.assertEqual(c.samples[-1][5]["shared_standard"][0], 384*M)
        self.assertEqual(c.samples[-1][5]["shared_large"][0], 128*M)
        c, _, _ = self.workload(pinning(anchor=2))
        self.assertEqual(c.samples[-1][5]["shared_large"][0], 384*M)

    def test_small_budget_never_changes_class(self):
        model = stream.Plan(stream.blocks(32*M), unified=True)
        model.allocate(1, 4, 20*M, 65536)
        self.assertEqual(model.active[1][0], 4)
        self.assertEqual(model.sample(20*M), (32*M, 1, 0))

    def test_remainder_can_cost_an_extra_block(self):
        c, _, _ = self.workload(remainder())
        self.assertEqual(c.samples[-1][5]["matching_classes"][0], 128*M)
        self.assertEqual(c.samples[-1][5]["separate64"][0], 192*M)

    def test_reject_unmodeled_events(self):
        for data in [checkpoint(1)+checkpoint(1),
                     checkpoint(1)+[(2, 1, 1, M, 65536), (2, 7, 1, 0, 0)]+checkpoint(3),
                     checkpoint(1)+[(2, 1+(8<<8), 1, M, 65536)]+alloc(2, 1, 0, M, 1)[1:]
                     +checkpoint(3, {0: (64*M, M)})]:
            with self.assertRaises(ValueError):
                self.workload(encode(data))

    def test_reject_substitution_in_native_receipt(self):
        c, _, _ = self.workload(mixed_classes())
        correct = (f"0 1 1 0 0 0 0 0\n0 2 3 {35*M+4096} {436*M} 5 1 6\n"
                   f"1 1 1 0 0 0 0 0\n1 2 3 {35*M+4096} {244*M} 3 1 6\n"
                   f"2 1 1 0 0 0 0 0\n2 2 3 {35*M+4096} {308*M} 4 1 6\n"
                   f"3 1 1 0 0 0 0 0\n3 2 3 {35*M+4096} {372*M} 5 1 6\n")
        self.assertEqual(placement.summarize(c, correct)["lower_capacity"], 1)
        for bad in (correct[:-2], correct*2, correct.replace("1 2 3", "0 2 3"),
                    correct.replace("3 1 6", "3 0 6"), correct.replace("5 1 6", "5 1 5"),
                    correct.replace(str(436*M), str(M))):
            with self.assertRaises(ValueError):
                placement.summarize(c, bad)

    @unittest.skipUnless(os.getenv("PUFFIN_STREAM_EXE"), "use the local WARP placement helper")
    def test_real_allocator_reports_both_directions(self):
        exe = Path(os.environ["PUFFIN_STREAM_EXE"])
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)/"test.bin"
            path.write_bytes(pinning())
            adverse = placement.run(path, exe)
            self.assertGreater(adverse["shared_minus_separate_bytes"]["final"], 0)
            self.assertLessEqual(adverse["large_minus_separate_bytes"]["final"], 0)
            self.assertLess(adverse["separate64_delta_bytes"]["final"], 0)
            path.write_bytes(pinning(anchor=2))
            self.assertGreater(placement.run(path, exe)["large_minus_separate_bytes"]["final"], 0)
            path.write_bytes(mixed_classes())
            compact = placement.run(path, exe)
            self.assertEqual(compact["shared_minus_separate_bytes"]["final"], -192*M)
            self.assertEqual(compact["large_minus_separate_bytes"]["final"], -128*M)
            self.assertEqual(compact["separate64_delta_bytes"]["final"], -64*M)
            path.write_bytes(remainder())
            self.assertEqual(placement.run(path, exe)["separate64_delta_bytes"]["final"], 64*M)


if __name__ == "__main__":
    unittest.main()
