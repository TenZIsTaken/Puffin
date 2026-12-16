from importlib.util import find_spec
from pathlib import Path
import random
from struct import pack
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_copy_reference as ref
from translation_copy_reference import Row


def image(rows):
    """Independent, tiny per-byte oracle. Never used for the gameplay file."""
    memory = {}
    for row in rows:
        for i in range(row.size):
            memory[row.dst, row.at + i] = row.kind, row.src, row.offset + i
    return memory


class IntervalTests(unittest.TestCase):
    def test_nested_partial_and_class_boundaries_adjust_source_offset(self):
        rows = [Row(0, 4, 0, 4, 64, 12), Row(2, 4, 1, 6, 8, 4),
                Row(3, 4, 2, 6, 0, 6), Row(1, 4, 0, 16, 76, 4)]
        route, spans, emitted, canonical = ref.resolve(rows)
        self.assertEqual(route, "spans")
        expected = [Row(0, 4, 0, 4, 64, 2), rows[2], Row(0, 4, 0, 12, 72, 4), rows[3]]
        self.assertEqual((spans, emitted, canonical), (expected, expected, expected))

    def test_interleaving_preserves_copy_order_but_hashes_grouped_mapping(self):
        rows = [Row(1, i % 2, 2, 4 * (i // 2), 4 * (i // 2), 4) for i in range(16)]
        route, _, emitted, canonical = ref.resolve(rows)
        self.assertEqual(route, "interleaved")
        self.assertEqual(emitted, rows)
        self.assertEqual(canonical, [Row(1, d, 2, 0, 0, 32) for d in range(2)])
        self.assertEqual(ref.resolve(rows[:-1])[0], "spans")
        self.assertEqual(ref.resolve([Row(1, i % 9, 10, i, i, 1) for i in range(18)])[0], "spans")

    def test_affine_mapping_requires_both_coordinates_and_matching_class(self):
        rows = [Row(1, 1, 2, 0, 0, 4), Row(1, 1, 2, 4, 4, 4), Row(1, 1, 2, 8, 10, 4),
                Row(2, 1, 2, 12, 14, 4), Row(2, 1, 3, 16, 18, 4)]
        route, spans, emitted, canonical = ref.resolve(rows)
        self.assertEqual(route, "linear")
        self.assertEqual(spans, rows)
        self.assertEqual(emitted, [Row(1, 1, 2, 0, 0, 8), *rows[2:]])
        self.assertEqual(canonical, emitted)

    def test_sparse_and_large_ranges_never_expand_to_bytes(self):
        limit = ref.U64
        rows = [Row(1, 1, 0, 0, 0, limit), Row(1, 1, 2, limit - 8, 0, 4)]
        self.assertEqual(ref.resolve(rows)[1][-1], Row(1, 1, 0, limit - 4, limit - 4, 4))
        # Deep nesting and many adjacent last writers.
        rows = [Row(2, 0, 1, i, i, 4096-i) for i in range(4096)]
        self.assertEqual(ref.resolve(rows)[3], [rows[0]])

    def test_scatter_chunks_groups_and_address_limits(self):
        rows = [Row(0, 0, 1, i*4, i*4, 4) for i in range(64)]
        self.assertEqual(ref.scatter(rows[:-1], rows), "small")
        self.assertEqual(ref.scatter(rows, [rows[0]._replace(size=65536*16384)])["dispatches"], 2)
        for patch, reason in (({"kind": 2}, "class_or_target"), ({"dst": 3}, "class_or_target"),
                              ({"offset": 3}, "alignment"), ({"at": 1 << 32}, "address_limit")):
            self.assertEqual(ref.scatter([rows[0]._replace(**patch), *rows[1:]], rows), reason)

    def test_writes_match_independent_byte_oracle(self):
        rng = random.Random(10543)
        for _ in range(250):
            rows = [Row(rng.randrange(4), rng.randrange(3), rng.randrange(3, 5),
                        rng.randrange(32), rng.randrange(32), rng.randrange(1, 9))
                    for _ in range(rng.randrange(1, 40))]
            expected = image(rows)
            for stage in ref.resolve(rows)[1:]:
                self.assertEqual(image(stage), expected)
                self.assertEqual(sum(x.size for x in stage), len(expected))


FIXTURE = [Row(0, 2, 0, 64, 96, 128), Row(0, 2, 1, 96, 4, 256)]


def encode(frame, batches, ids):
    data = pack("<III", frame, len(batches), ids)
    for rows in batches:
        data += pack("<I", len(rows))
        data += b"".join(pack("<IIIQQQ", *row) for row in rows)
    return data


def sign(body):
    return body + ref.blake3(body).digest()


def fixture(first=None, ids=3, frames=range(64), start=7, magic=b"PFCP0001"):
    first = [FIXTURE] if first is None else first
    header = pack("<8sQI", magic, start, 64)
    records = [encode(0, first, ids)] + [encode(i, [FIXTURE], 3) for i in frames[1:]]
    trailer = pack("<III", ref.U32, len(records), sum(map(len, first)) + 2*(len(records)-1))
    return sign(header + b"".join(records) + trailer)


@unittest.skipUnless(find_spec("blake3"), "install blake3 to verify authenticated inventories")
class FileTests(unittest.TestCase):
    def test_v2_phase_records_share_ids_and_match_the_rust_capture(self):
        heap = [Row(0, 1, 0, 0, 0, 8)]
        pieces = [Row(3, 2, 0, 0, 16, 12)]
        owned = [Row(1, 3, 0, 0, 32, 4), Row(2, 3, 0, 4, 36, 4)]
        phases = ([heap, pieces, owned], [pieces, owned, heap])
        body = pack("<8sQI", b"PFCP0002", 7, 64)
        body += b"".join(encode(i, phases[i % 2], 4) for i in range(64))
        result = ref.analyze(sign(body + pack("<III", ref.U32, 64, 256)))
        self.assertEqual(result["input_blake3"], "820c669e1db8c03d4b3b68e3233ab3eae4091cbb5b0c83d05a136cd96c80ec31")
        ref.verify(result, "e4654a06da2b79e5c754cb928b4c07f8608068cb6a5ed5115e83e177727fa46c",
                   [64] * 4, [512, 256, 256, 768])
        self.assertEqual(result["totals"]["triples"], 64)
        self.assertEqual(result["totals"]["lists"], 64)
        self.assertEqual(result["totals"]["batches"], 192)

    def test_phase_order_and_legacy_pair_limits_are_versioned(self):
        def phase(kinds):
            return [[Row(kind, i + 1, 0, 0, 0, 4)] for i, kind in enumerate(kinds)]
        for kinds in [(0, 3), (0, 2), (3, 1), (3, 0), (1, 0), (0, 3, 2), (3, 2, 0)]:
            result = ref.analyze(fixture(phase(kinds), len(kinds) + 1, magic=b"PFCP0002"))
            self.assertEqual(result["totals"]["batches"], 63 + len(kinds))
        for kinds in [(0, 1, 3), (2, 3), (1, 2), (0, 3, 2, 1)]:
            with self.assertRaises(ValueError):
                ref.analyze(fixture(phase(kinds), len(kinds) + 1, magic=b"PFCP0002"))
        shared_target = [[Row(0, 1, 0, 0, 0, 4)], [Row(3, 1, 0, 4, 4, 4)]]
        for data in (fixture(shared_target, 2, magic=b"PFCP0002"),
                     fixture([phase([0])[0] + phase([1])[0]], 2, magic=b"PFCP0002"),
                     fixture(phase([0, 3, 2]), 4), fixture(phase([0, 1])),
                     fixture(magic=b"PFCP0003")):
            with self.assertRaises(ValueError):
                ref.analyze(data)

    def test_rust_capture_fixture_exact_digest_and_class_totals(self):
        data = fixture()
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "fixture.vku"
            path.write_bytes(data)
            result = ref.read(path)
            self.assertEqual(path.read_bytes(), data)
        expected = [[Row(0, 2, 0, 64, 96, 32), FIXTURE[1]]]
        digest = ref.blake3(b"".join(encode(i, expected, 3) for i in range(64))).hexdigest()
        self.assertEqual(digest, "8dfa1b04932124036156b371c9f06403c246cf06b8ef8e0c40442ddcdb3fd5b0")
        ref.verify(result, digest, [128, 0, 0, 0], [64*288, 0, 0, 0])
        self.assertEqual(result["totals"]["overwritten_bytes"], 64 * 96)
        self.assertEqual([f["frame"] for f in result["per_frame"]], list(range(7, 71)))
        for kwargs in ({"digest": "00"*32}, {"copies": [127, 0, 0, 0]}, {"sizes": [0]*4}):
            with self.assertRaises(ValueError):
                ref.verify(result, **kwargs)

    def test_paired_sources_scatter_eligibility_and_repeated_frame(self):
        owned = [Row(1, 3, 0, 0, 0, 8), Row(2, 3, 1, 8, 8, 8)]
        heap = [Row(0, 2, i%2, i*32768, i*32768, 16388) for i in range(64)]
        data = fixture([owned, heap], 4, frames=[0, *range(64)])
        result = ref.analyze(data)
        self.assertEqual(result["totals"]["lists"], 65)
        self.assertEqual(result["totals"]["batches"], 66)
        self.assertEqual(result["classes"]["taken"]["emitted_bytes"], 8)
        self.assertEqual(result["per_frame"][0]["copies_by_class"], [66, 1, 1, 0])
        self.assertEqual(result["per_frame"][0]["bytes_by_class"], [64*16388 + 288, 8, 8, 0])
        self.assertEqual(result["scatter"]["single"]["copies"], 0)
        self.assertEqual(result["scatter"]["requires_split"]["groups"], 2)
        self.assertEqual(result["scatter"]["requires_split"]["entries"], 128)
        self.assertEqual(ref.analyze(fixture([heap]))["scatter"]["single"]["dispatches"], 2)

    def test_bad_frames_ranges_classes_ranks_and_grouping(self):
        for data in (fixture(start=0), fixture(start=ref.U64-63), fixture(frames=range(63)),
                     fixture(frames=[0, 2, 1, *range(3, 64)]), fixture(ids=4), fixture(ids=2),
                     fixture([[]]), fixture([FIXTURE, FIXTURE]),
                     fixture([[Row(1, 1, 0, 0, 0, 1), Row(0, 2, 1, 1, 1, 2)]]),
                     fixture([[Row(2, 1, 0, 0, 0, 1)]*65, [Row(0, 2, 0, 0, 0, 1)]*64])):
            with self.assertRaises(ValueError):
                ref.analyze(data)
        for patch in (dict(kind=4), dict(src=2), dict(at=ref.U64), dict(offset=ref.U64), dict(size=0)):
            with self.assertRaises(ValueError):
                ref.analyze(fixture([[FIXTURE[0]._replace(**patch), FIXTURE[1]]]))

    def test_truncation_trailer_counts_digest_and_extra_bytes(self):
        data = fixture()
        body = data[:-32]
        for bad in (data[:-1], data[:-32] + bytes(32), sign(body[:35] + body[36:]),
                    sign(body[:-12] + b"extra" + body[-12:]), sign(body[:-4] + pack("<I", 129)),
                    sign(body[:-12] + bytes(12)), sign(body[:32] + pack("<I", 65537) + body[36:])):
            with self.assertRaises(ValueError):
                ref.analyze(bad)


if __name__ == "__main__":
    unittest.main()
