from pathlib import Path
import struct
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_link_candidates as catalog


def container(parts):
    offset = 32 + 4 * len(parts)
    offsets = bytearray()
    body = bytearray()
    for tag, data in parts:
        offsets.extend(struct.pack("<I", offset + len(body)))
        body.extend(struct.pack("<4sI", tag, len(data)) + data)
    return b"DXBC" + bytes(20) + struct.pack("<II", offset + len(body), len(parts)) + offsets + body


class LinkCandidates(unittest.TestCase):
    def test_mixed_order_and_fixed_width_hashes(self):
        pixel = struct.pack("<BQ", 1, 2)
        mesh = struct.pack("<BQ", 7, 0x33445566778899aa)
        for stages in (mesh + pixel, pixel + mesh):
            self.assertEqual(catalog.pair(b"\2" + stages + b"\0"),
                             ("33445566778899aa", "0000000000000002"))
        self.assertIsNone(catalog.pair(b"\1" + mesh + b"\1"))
        for bad in (b"", b"\2" + mesh + pixel, b"\2" + mesh * 2 + b"\0",
                    b"\1" + mesh + b"\2", b"\1\10" + bytes(9)):
            with self.assertRaises(ValueError):
                catalog.pair(bad)

    def test_output_table_boundaries(self):
        signature = (b"OSG1", struct.pack("<II", 2, 8) + bytes(64))
        valid = container([signature, (b"DXIL", b"abcd")])
        self.assertEqual(catalog.outputs(valid), 2)
        for bad in (valid[:10], valid[:-1], container([signature] * 2),
                    container([(b"OSG1", signature[1][:-1])]),
                    container([(b"OSG1", struct.pack("<II", 0, 2))]),
                    container([(b"ISG1", signature[1])])):
            with self.assertRaises(ValueError):
                catalog.outputs(bad)
        for offset in [0, 31, 39, 41, len(valid), 0xffffffff]:
            with self.assertRaises(ValueError):
                catalog.outputs(valid[:36] + struct.pack("<I", offset) + valid[40:])

    def test_torn_stream_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "frozen.bin"
            tag = b"VICPSOS1"
            row = struct.pack("<I", 3) + b"abc"
            path.write_bytes(tag + row * 2)
            self.assertEqual(list(catalog.records(path, tag)), [b"abc", b"abc"])
            for bad in [b"", b"x" * 8, tag + bytes(4), tag + b"\xff" * 4,
                        *(tag + row + row[:i] for i in range(1, len(row)))]:
                path.write_bytes(bad)
                with self.assertRaises(ValueError):
                    list(catalog.records(path, tag))
