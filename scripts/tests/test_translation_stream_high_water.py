"""PFSTRM03 synthetic recorder streams. No driver or captured input."""
import hashlib
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from zlib import crc32

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_stream_evacuation as evacuation
import translation_stream_placement as placement
import translation_stream_replay as stream
from test_translation_stream_replay import M, alloc, checkpoint, free, read


U = 65536
TAG = 1 << 63


def encode(*groups, block=128*M, version=b"PFSTRM03"):
    result = bytearray(struct.pack("<8sQQ", version, block, 100))
    checksum = crc32(result)
    for sequence, group in enumerate(groups):
        payload = b"".join(struct.pack("<QIIQQ", *row) for row in group)
        header = struct.pack("<II", sequence, len(payload))
        checksum = crc32(header+payload, checksum)
        result.extend(header+struct.pack("<I", checksum)+payload)
    return result


def request(key, size=M, t=2, move=False):
    return t, 1 | ((6 + 8*move) << 8), key, size, U


def claim(key, page, offset=0, t=2):
    return t, 2, key, TAG | page, offset


def birth(page, size=64*M, t=2):
    return t, 10, page, size, U


def drop(page, size=64*M, t=2):
    return t, 11, page, size, U


def finish(key, op=3, t=2):
    return t, op, key, 0, 0


def fresh(key, page, cap=64*M, size=M, t=2):
    return [request(key, size, t), birth(page, cap, t), claim(key, page, t=t), finish(key, t=t)]


def census(t, cap, live):
    return checkpoint(t, {0: (cap, live)})


class ExplicitPages(unittest.TestCase):
    def rejects(self, rows, reason):
        # Two valid censuses already exist. A malformed suffix must fail
        # independently of whether the recorder sampled its new population.
        with self.assertRaisesRegex(ValueError, reason):
            read(encode(checkpoint(0)+checkpoint(1), rows))

    def test_fixed_pool_zero_dedicated_and_explicit_pages_have_disjoint_ownership(self):
        rows = fresh(1, 1, size=16*M)
        rows += alloc(2, 2, 0, M, 1) + alloc(2, 3, 5, 20*M, 0)
        rows += alloc(2, 4, 2, 4096, 2, align=4096) + fresh(5, 2, 8*M, 4*M)
        data = encode(checkpoint(1), rows[:2], rows[2:],
                      checkpoint(3, {0: (136*M, 21*M), 2: (32*M, 4096)}, 20*M))
        c, digest = read(data)
        self.assertEqual(digest, hashlib.sha256(data).hexdigest())
        self.assertEqual(c.samples[-1][6][0], (136*M, 21*M))
        result = stream.report(c, digest)
        self.assertEqual(result["format"], "PFSTRM03")
        self.assertEqual(result["modeled_layouts"], {})
        self.assertEqual(result["pools"]["medium"]["final_capacity"], 64*M)
        self.assertEqual(result["pools"]["medium"]["final_hole_bytes"], 63*M)
        self.assertEqual(result["pools"]["high_water"]["final_capacity"], 72*M)
        self.assertEqual(result["pools"]["high_water"]["final_hole_bytes"], 52*M)
        self.assertEqual(result["measured_bytes"]["capacity"]["final"], 188*M)
        self.assertEqual(result["measured_bytes"]["holes"]["final"], 147*M-4096)

    def test_spare_survives_reuse_disposition_and_delayed_com_release(self):
        rows = fresh(1, 1, 8*M, 4*M) + free(2, 1) + census(3, 8*M, 0)
        rows += [request(2, 8*M, 4), claim(2, 1, t=4), finish(2, t=4)]
        rows += fresh(3, 2, 6*M, 3*M, t=4) + census(5, 14*M, 11*M)
        # Two outstanding COM releases may complete in either order.
        rows += [finish(2, 5, 6), finish(3, 5, 6), finish(2, 6, 6),
                 drop(2, 6*M, 6), finish(3, 6, 6)] + census(7, 8*M, 0)
        # A trailing page is real but outside the last census.
        rows += fresh(4, 3, 64*M, 16*M, t=8)
        c, digest = read(encode(checkpoint(1), rows))
        result = stream.report(c, digest)
        self.assertEqual(result["uncheckpointed_tail_events"], 4)
        self.assertEqual(result["high_water_to_end"]["births"], 2)
        self.assertEqual(result["high_water_to_end"]["disposals"], 1)
        self.assertEqual(result["high_water_to_end"]["event_peak_capacity"], 14*M)
        self.assertEqual(result["high_water_to_end"]["pages"], 1)
        self.assertEqual(result["pools"]["high_water"]["final_empty_bytes"], 8*M)
        self.assertEqual(result["measured_bytes"]["holes"]["final"], 0)
        window = stream.report(c, digest, start_us=3, end_us=5)
        self.assertEqual(window["pools"]["high_water"]["new_blocks_in_window"], 1)
        self.assertEqual(window["pools"]["high_water"]["disposed_in_window"], 0)
        self.assertEqual(window["measured_bytes"]["holes"]["final"], 3*M)
        self.assertEqual(window["measured_bytes"]["empty_blocks"]["final"], 0)

    def test_concurrent_fixed_calls_cancellation_failed_creation_and_fallback(self):
        rows = [request(1), birth(1), request(2, move=True), finish(2, 7)]
        rows += alloc(2, 3, 3, 3*M, 1) + [claim(1, 1), finish(1)]
        rows += [request(4, move=True), claim(4, 1, M), finish(4)]
        rows += [request(5, 8*M), claim(5, 1, 2*M), finish(5, 4)] + free(2, 5)
        rows += alloc(2, 6, 4, 8*M, 2)
        rows += checkpoint(3, {0: (64*M, 2*M), 3: (64*M, 3*M), 4: (128*M, 8*M)})
        result = stream.report(*read(encode(checkpoint(1), rows)))
        self.assertEqual(result["totals_to_end"], dict(
            attempts=6, placement_failures=1, cancelled=1, created=4,
            freed=1, relocation_attempts=2, held=4))
        self.assertEqual(result["high_water_to_end"]["attempts"], 4)
        self.assertEqual(result["high_water_to_end"]["relocation_attempts"], 2)
        self.assertEqual(result["high_water_to_end"]["placement_failures"], 1)
        self.assertEqual(result["high_water_to_end"]["cancelled"], 1)

    def test_new_claim_can_follow_release_before_old_com_completion(self):
        rows = fresh(1, 1) + [finish(1, 5), request(2), claim(2, 1), finish(1, 6), finish(2)]
        result = stream.report(*read(encode(checkpoint(1), rows + census(3, 64*M, M))))
        self.assertEqual(result["high_water_to_end"]["births"], 1)
        self.assertEqual(result["measured_bytes"]["occupied"]["final"], M)

    def test_bad_size_header_opcode_and_alignment(self):
        for rows, reason in (
            ([request(1, 0)], "bad size"),
            ([request(1, M+4096)], "bad explicit"),
            ([request(1, 16*M+U)], "bad explicit"),
            ([(2, 1537, 1, M, 4096)], "bad explicit"),
            ([(2, 1793, 1, M, U)], "request ID"),
            ([(2, 5633, 1, M, U)], "request ID"),
            ([(2, 9, 0, 0, 0)], "overflow"),
            ([request(1), (2, 266, 1, 64*M, U)], "flagged"),
            (alloc(2, 1, 0, 2*M, 1), "fallback"),
        ):
            with self.subTest(rows=rows):
                self.rejects(rows, reason)
        with self.assertRaisesRegex(ValueError, "high-water layout"):
            read(encode(checkpoint(1), checkpoint(2), block=64*M))
        with self.assertRaisesRegex(ValueError, "high-water layout"):
            stream.Capture(128*M, 0, separate_xl=True, high_water=True)

    def test_birth_requires_nonmove_request_and_first_matching_claim(self):
        for rows, reason in (
            ([birth(1)], "standalone"),
            ([request(1, move=True), birth(1)], "eligible"),
            ([request(1), birth(2)], "serial"),
            ([request(1), birth(1, 7*M)], "eligible"),
            ([request(1), birth(1), finish(1, 7)], "incomplete page"),
            ([request(1), birth(1), claim(1, 1, U)], "wrong claim"),
            ([request(1), birth(1), request(2), claim(2, 1)], "wrong claim"),
            ([request(1), request(2, move=True), birth(1), claim(2, 1)], "wrong claim"),
            ([request(1), birth(1), request(2), birth(2)], "birth"),
            ([request(1), birth(1), claim(1, 2)], "unknown"),
            ([request(1), birth(1), (2, 2, 1, 1, 0)], "unknown"),
            ([request(1), birth(1), claim(1, (1 << 32)+1)], "unknown"),
            ([request(1), birth(1), claim(1, 1), finish(1, 7)], "cancellation"),
        ):
            with self.subTest(rows=rows):
                self.rejects(rows, reason)

    def test_detect_overlaps_stale_serial_and_wrong_retained_spare(self):
        both = fresh(1, 1, 8*M, 8*M) + fresh(2, 2, 8*M, 8*M)
        spare = both + free(2, 1)
        release = spare + [finish(2, 5)]
        gone = release + [drop(2, 8*M), finish(2, 6)]
        for rows, reason in (
            (both + [request(3), claim(3, 1)], "overlap"),
            (both + [request(3), claim(3, 1, 8*M)], "bounds"),
            (both + [request(3), claim(3, 1, 4096)], "claim"),
            (both + [finish(1, 5), drop(1, 8*M)], "unmatched"),
            (both + [request(3), drop(2, 8*M)], "unmatched"),
            (spare + [request(3, move=True), claim(3, 1)], "relocation"),
            (release + [finish(2, 6)], "missing page"),
            (release + [drop(1, 8*M)], "unmatched"),
            (release + [drop(2, 4*M)], "unmatched"),
            (release + [(2, 11, 2, 8*M, 4096)], "unmatched"),
            (release + [request(3), claim(3, 1)], "retiring"),
            (release, "incomplete page"),
            (gone + [request(3), birth(2, 8*M)], "serial"),
            (gone + [request(3), claim(3, 2)], "unknown"),
            (gone + [request(3), drop(2, 8*M)], "unmatched"),
            (gone + census(3, 0, 0), "pool"),
            (gone + census(3, 16*M, 0), "pool"),
            (both + census(3, 16*M, 8*M), "pool"),
        ):
            with self.subTest(rows=rows[-2:]):
                self.rejects(rows, reason)

    def test_explicit_capacity_and_page_count_limits(self):
        for pages, cap in ((64, 64*M), (256, 8*M)):
            rows = []
            for key in range(1, pages+1):
                rows.extend(fresh(key, key, cap, min(cap, 16*M)))
            self.rejects(rows + [request(pages+1), birth(pages+1, cap)], "budget")

    def test_packet_integrity_and_legacy_models_refuse_unmodeled_pages(self):
        data = encode(checkpoint(1), fresh(1, 1), census(3, 64*M, M))
        for altered in (data[:-4], data[:-1]+b"x", b"PFSTRM01"+data[8:]):
            with self.assertRaisesRegex(ValueError, "corrupt"):
                read(altered)
        for v in (b"PFSTRM01", b"PFSTRM02"):
            with self.assertRaisesRegex(ValueError, "flags"):
                read(encode(checkpoint(1), fresh(1, 1), census(3, 64*M, M), version=v))
            with self.assertRaisesRegex(ValueError, "opcode"):
                read(encode(checkpoint(1), [birth(1)], version=v))
        with tempfile.TemporaryDirectory() as root:
            path = Path(root)/"capture.bin"
            path.write_bytes(data)
            for operation in (placement.workload, evacuation.read):
                with self.assertRaisesRegex(ValueError, "PFSTRM03 unsupported"):
                    operation(path)
            with self.assertRaisesRegex(ValueError, "high-water layout"):
                stream.load(path, custom=[64]*5)


if __name__ == "__main__":
    unittest.main()
