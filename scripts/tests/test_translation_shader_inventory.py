from hashlib import sha256
from io import BytesIO
from pathlib import Path
import struct
import sys
import unittest
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_shader_inventory as inv


def native(length=4, extra=b"", size=208):
    data = bytearray(192)
    struct.pack_into("<Q", data, 0, 6)
    for at in (8, 16, 24, 32, 40, 48, 72, 96):
        struct.pack_into("<Q", data, at, 104 if at == 48 else 0xDEADBEEFDEADBEEF)
    struct.pack_into("<QQ", data, 104, 188, length)
    compressed = zlib.compress(struct.pack("<4sIQ", b"FSSM", 257, len(data)) + data) + extra
    return struct.pack("<4sIQQ", b"XBCH", 3, len(compressed), size) + compressed


def container(bc=b"NOBC", blob=None):
    prefix = b""
    if blob is not None:
        prefix = struct.pack("<4s5I", b"XDAT", 1, 36, 13, 48, len(blob)) + blob
        prefix += bytes(-len(prefix) % 4)
    words = (24 + len(prefix) + len(bc)) // 4
    dxil = struct.pack("<II4sIII", 102, words, b"DXIL", 262, 16 + len(prefix), len(bc)) + prefix + bc
    # A false magic match straddles the FourCC and digest.
    header = b"DXBC\xc0\xde" + bytes(14) + struct.pack("<4I", 1, len(dxil) + 44, 1, 36)
    return header + struct.pack("<4sI", b"DXIL", len(dxil)) + dxil


def stream(*rows):
    return BytesIO(b"VICPSHD1" + b"".join(struct.pack("<I", len(row)) + row for row in rows))


class ShaderInventoryTests(unittest.TestCase):
    def test_counts_distinct_and_only_declared_magic(self):
        stripped = container(blob=native())
        present = container(b"BC\xc0\xde")
        hybrid = container(b"BC\xc0\xde", native())
        target = sha256(stripped).hexdigest()[:16]
        result = inv.inventory(stream(stripped, present, stripped, hybrid), {target}, sha256)
        self.assertEqual(result["records"], 4)
        self.assertEqual(result["distinct"]["containers"], 3)
        self.assertEqual(result["distinct"]["llvm_magic"], 2)
        self.assertEqual(result["distinct"]["with_native"], 2)
        self.assertEqual(result["heaviest"]["nobc_with_native"], 1)
        self.assertEqual(result["heaviest"]["llvm_magic"], 0)
        self.assertNotIn(target, str(result))

    def test_stage_bounds_and_bounded_expansion(self):
        for blob in (native(length=8), native(length=0), native(extra=b"x"),
                     native(size=207), native(size=inv.MAX_BYTES + 1), native()[:-1]):
            with self.assertRaises(ValueError):
                inv.inspect(container(blob=blob))

    def test_container_offsets_and_stream_limits(self):
        for at in (24, 32, 40, 48, 60, 64, 72, 84):
            damaged = bytearray(container(blob=native()))
            struct.pack_into("<I", damaged, at, 0xFFFFFFFF)
            with self.assertRaises(ValueError):
                inv.inspect(damaged)
        with self.assertRaises(ValueError):
            inv.inventory(BytesIO(stream(container()).getvalue()[:-1]), set(), sha256)
        with self.assertRaises(ValueError):
            inv.inventory(stream(container()), {"missing"}, sha256)

    def test_report_requires_exact_marks(self):
        a, b, c = ("a" * 16, "b" * 16, "c" * 16)
        report = {"build": inv.BUILD, "segment": "route",
                  "heaviest": [f"draws: mesh {a} + pixel {b}", f"compute {c}",
                               f"between lists: after compute {'d' * 16}"]}
        self.assertEqual(inv.sampled(report), {a, b, c})
        with self.assertRaises(ValueError):
            inv.sampled({**report, "segment": "other"})


if __name__ == "__main__":
    unittest.main()
