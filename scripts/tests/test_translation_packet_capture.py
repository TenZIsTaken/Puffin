"""Independent binary writer and scalar packet cost oracle. No game data."""
from collections import Counter
from importlib.util import find_spec
from pathlib import Path
from random import Random
from struct import pack
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_packet_capture as capture


def seal(body):
    from blake3 import blake3
    return bytes(body) + blake3(body).digest()


def rows(seed):
    rng = Random(seed)
    for n in range(2048):
        chunk, local = divmod(n, 256)
        reason = rng.choice([1, 2, 6, 7, 8, 9, 12, 15, 18]) if rng.randrange(28) == 0 else 0
        if not local:
            gap, token = 1, 0
        elif rejected:
            gap = 6
        elif rng.randrange(26) == 0:
            gap = rng.choice([2, 3, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14])
        else:
            gap = 0
        if gap:
            table, bundle = 12, 80
        old = table, bundle
        if rng.randrange(7) == 0:
            table = 12 + rng.randrange(16)
        if rng.randrange(21) == 0:
            bundle += 3
        setters = 4 if gap else 2 + (old[0] != table) + (old[1] != bundle)
        rejected = bool(reason)
        token += not rejected
        yield (n, chunk + 1, gap, reason, table, bundle, setters, token)


def image(events):
    body = bytearray(pack("<8sQI", b"PFRPKT01", 1234567, 2048))
    offsets = []
    for n, chunk, gap, reason, table, bundle, setters, token in events:
        offsets.append(len(body))
        argc = 4 + chunk % 2
        body += pack("<IQ4BHH", n, chunk, gap, reason, argc, 0 if reason else 4, 4, setters)
        body += pack("<IIIiI", 36, 1, n, -n, 2) if argc == 5 else pack("<IIII", 12, 1, n, 1)
        if reason:
            continue
        body += pack("<11Q", 300 + chunk, 3, 8 + chunk, 100, 24, 80, 7, 0, 22, 0, 5)
        body += pack("<4BII", 1, 0, 2, 0, n, 0xffffffff)
        body += pack("<4BI", 2, 0, 1, 0, token)
        body += pack("<4BI", 4, 0, 1, 0x82, table)
        body += pack("<4BI", 5, 1, 1, 3, bundle)
    return body, offsets


def oracle(events, indexed):
    # Independent greedy pass over the original synthetic inputs. The
    # constants and CBV always change, the bundle can never change, and
    # the single can change only in the indexed variant. Charge all
    # inherited roots, the execute, the restores and both PSO changes.
    total = Counter()
    sizes = Counter()
    group = []

    def finish():
        n = len(group)
        if n < 2:
            return
        floor = n + sum(row[6] for row in group[1:])
        calls = 10 if indexed else 5
        if calls < floor:
            sizes[n] += 1
            total["packed_draws"] += n
            total["modeled_calls_saved_vs_floor"] += floor - calls
            total["observed_draw_and_root_calls_for_packed_rows"] += floor + group[0][6]
            total["argument_bytes"] += n * (16 + 4 * (group[0][1] % 2) + 16 + 4 * indexed)

    for row in events:
        if (row[2] or row[3] or len(group) == 64 or
                group and (group[-1][5] != row[5] or not indexed and group[-1][4] != row[4])):
            finish()
            group = []
        if not row[3]:
            group.append(row)
    finish()
    return total, sizes


@unittest.skipUnless(find_spec("blake3"), "private binary digest needs blake3")
class PacketEvidence(unittest.TestCase):
    def test_both_policies_match_independent_scalar_oracle(self):
        for seed in [0, 17, 88, 359]:
            events = list(rows(seed))
            result = capture.report(seal(image(events)[0]))
            self.assertEqual(result["skip"], 1234567)
            self.assertEqual(result["chunks"], 8)
            self.assertEqual(sum(result["outcomes"].values()), 2048)
            for key, indexed in [("original", False), ("indexed_singles", True)]:
                counts, sizes = oracle(events, indexed)
                self.assertEqual(result[key]["packet_sizes"], sizes)
                for name, expected in counts.items():
                    self.assertEqual(result[key][name], expected)

    def test_concurrent_windows_sort_inside_chunks_and_preserve_base_vertex(self):
        # Two chunks recorded simultaneously. A global attempt gap does not
        # mean a gap inside a single worker-owned chunk.
        events = []
        for chunk in [1, 2]:
            for i in range(1024):
                n = 2 * i + chunk - 1
                events.append((n, chunk, int(i == 0), 0, i + 1, 9000, 3, i + 1))
        data = seal(image(events)[0])
        _, samples = capture.parse(data)
        self.assertEqual(samples[1].event.args, (36, 1, 2, -2, 2))
        self.assertEqual(samples[1].event.context.views.index(samples[1].event.values[2]), 2)
        result = capture.report(data)
        self.assertEqual(result["original"]["packets"], 0)
        self.assertEqual(result["indexed_singles"]["packet_sizes"], {64: 32})

    def test_redigested_mutations_are_rejected(self):
        source = [(n, 1, int(n == 0), 0, 4, 400, 2, n + 1) for n in range(2048)]
        body, offsets = image(source)
        # Row offsets. 20-byte header, five indexed arguments, eleven Qs,
        # then the logical roots in physical parameter order.
        row = offsets[1]
        for delta, value in [(0, 0), (4, 2), (12, 1), (12, 6), (12, 255), (13, 1), (14, 3), (15, 5),
                             (16, 3), (18, 1), (20, 0), (40, 2), (48, 5), (56, 0), (64, 101),
                             (72, 123), (80, 55), (88, 1), (96, 9), (104, 3), (112, 2), (120, 1),
                             (128, 0), (129, 2), (130, 65), (140, 1), (144, 0), (144, 7),
                             (151, 0x42), (159, 0)]:
            corrupt = body.copy()
            corrupt[row + delta] = value
            with self.subTest(delta=delta, value=value), self.assertRaises(ValueError):
                capture.parse(seal(corrupt))

    def test_declared_counts_checksum_and_truncation_fail_closed(self):
        body, _ = image(list(rows(32)))
        for data in [seal(body)[:-1], seal(body[:-1]), seal(body + b"x"), seal(body[:16] + pack("<I", 100)),
                     seal(body[:12]), seal(body[:16] + pack("<I", 2049) + body[20:])]:
            with self.assertRaises(ValueError):
                capture.parse(data)


if __name__ == "__main__":
    unittest.main()
