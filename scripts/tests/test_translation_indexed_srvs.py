from dataclasses import replace
import importlib.util
from pathlib import Path
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_indexed_srvs as abi


def layout(indices=(0, 1, 2, 3), views=(), tables=(11,), bundle=0, uavs=()):
    users = tuple((i, 0, abi.PROMOTED_SHIFTS if i == indices[-1] else 0, 0) for i in indices)
    resources = tuple((i, 0, i, s) for i, s in enumerate(tables))
    return abi.Layout("ms", users, len(views) * 2, resources, bundle, int(bool(uavs)), views, uavs)


def encoded():
    def words(*numbers):
        return struct.pack("<" + "I" * len(numbers), *numbers)
    # MS, four user words' extent, one system table and one promoted
    # root SRV. t0 is raw. t1 and t2 share a bundle. One raw table UAV.
    return (b"VSH5" + words(6, 4) + b"DXBC"
            + words(2, 0, 0, abi.PROMOTED_SHIFTS, 0, 3, 0, abi.USER_ZERO, 0)
            + words(0, 0, 0, 2) + bytes((abi.SLOT_TABLES, 128)) + words(0)
            + words(0, 0, 0, 0, 0, 0, 0, 0)
            + words(1, 128, 3, 4, 512)
            + words(3, 0, 3, 6, 11, 1, 3, 12, 2, 2, 3, 14, 130)
            + words(2, 0, 1, 0, 6, 0, 11, 0, 1))


class Cache(unittest.TestCase):
    def test_entry_layout_and_budgets(self):
        x = abi.decode(encoded())
        self.assertEqual(x.singles, ((0, 3, 6, 11),))
        self.assertEqual(x.dimensions(False), (4, 4, 10))
        self.assertEqual(x.root_shifts, (0,))
        self.assertEqual(x.uav_shifts, (14,))
        self.assertEqual(abi.shift_offset(x), 2)
        self.assertEqual(abi.kind(2 | 128), "other_texture")
        self.assertEqual(abi.kind(10 | 128), "typed")

    def test_invalid_layout_and_encoding(self):
        for body in (encoded()[:-1], encoded() + b"\0", b"VSH6" + encoded()[4:], encoded()[:15]):
            with self.assertRaises(ValueError):
                abi.decode(body)
        for bad in ({"indices": (1, 1)}, {"indices": (5, 3)}, {"bundle": 2}):
            with self.assertRaises(ValueError):
                layout(**bad)

    @unittest.skipUnless(importlib.util.find_spec("blake3"), "optional blake3 module")
    def test_key_bound_digest(self):
        import blake3
        key = bytes(32)
        data = encoded() + blake3.blake3(key + encoded()).digest()
        self.assertEqual(abi.verify(data, key), abi.decode(encoded()))
        for bad_key, blob in ((bytes(range(32)), data), (key, data[:-1]), (key, data + b"x")):
            with self.assertRaises(ValueError):
                abi.verify(blob, bad_key)


class Capacity(unittest.TestCase):
    def test_rounding_and_dense_layout(self):
        # Four live words at sparse offsets. Packing shrinks the root but
        # leaves no tail room for one more index.
        x = layout((9, 14, 17, 18))
        self.assertEqual(x.dimensions(False), (19, 20, 21))
        self.assertEqual(x.dimensions(True), (4, 4, 5))
        self.assertEqual(abi.capacity(x, 1, "padded"), (0, 0))
        self.assertEqual(abi.capacity(x, 1, "tail"), (1, 0))
        self.assertEqual(abi.capacity(x, 1, "dense_tail"), (0, 0))
        self.assertEqual(abi.capacity(x, 1, "dense_combined"), (1, 0))
        # Intra-row holes alone don't trigger relocation.
        self.assertEqual(layout((0, 3)).dimensions(True), (4, 4, 5))
        self.assertEqual(abi.capacity(layout(()), 1, "dense_tail"), (0, 0))

    def test_take_largest_legal_subset_and_keep_bundle(self):
        x = layout(tables=(2,) * 7, bundle=2)
        self.assertEqual(abi.capacity(x, 5, "dense_tail"), (4, 4))
        self.assertEqual(len(replace(x, bundle=1).singles), 7)
        result = abi.report([x])
        self.assertEqual(result["counts"]["bundled"], 2)
        self.assertEqual(result["single_shapes"]["float2d"], 5)
        self.assertEqual(result["policies"]["all"]["tail"]["tables"], 4)

    def test_entire_stage_keeps_its_raw_word_and_counts_bundle_only_once(self):
        x = layout((9, 14, 17, 18), tables=(11, 2, 2, 130), bundle=3)
        result = abi.whole_stages([x])
        self.assertEqual(result["accepted"], 1)
        self.assertEqual(result["single_tables"], 1)
        self.assertEqual(result["bundles"], 1)
        self.assertEqual(result["indices"], 4)
        self.assertEqual(result["constants_original"], 20)
        self.assertEqual(result["constants_dense"], 4)
        self.assertEqual(result["constants_indexed"], 8)
        self.assertEqual(result["saved_vs_original"], 14)
        self.assertEqual(result["growth_vs_dense"], 2)
        self.assertEqual(result["fits_dense_budget"], 0)

    def test_bundle_only_gaps_are_not_indices(self):
        x = layout((0, 1, 2, 7), tables=(2, 2, 2, 2), bundle=4)
        x = replace(x, tables=tuple((t * 2, s, i, k) for t, s, i, k in x.tables))
        result = abi.whole_stages([x])
        self.assertEqual(result["accepted"], 1)
        self.assertEqual(result["indices"], 4)
        self.assertEqual(result["bundle_only"], 1)
        self.assertEqual(result["bundle_holes"], 3)
        self.assertEqual(result["saved_vs_original"], 1)

    def test_full_stage_is_all_or_nothing_with_physical_cap(self):
        x = layout((0, 1, 2, 7), tables=(2,) * 5, bundle=5)
        y = layout((0, 1, 2, 63), tables=(2,) * 61, bundle=61)
        z = layout((0, 1, 2, 63), tables=(2,) * 60, bundle=60)
        result = abi.whole_stages([x, y, z, layout(()), layout(tables=())])
        self.assertEqual(result["candidates"], 3)
        self.assertEqual(result["accepted"], 1)
        self.assertEqual(result["indices"], 60)
        self.assertEqual(result["largest_new_block"], 64)
        self.assertEqual(result["excluded_without_user_data"], 1)
        self.assertEqual(result["over_budget"], 2)

    def test_shift_conflicts_and_bounds(self):
        self.assertIsNone(abi.shift_offset(layout(views=(0,), uavs=(0,))))
        self.assertIsNone(abi.shift_offset(layout(tables=(11,) * 17)))
        self.assertIsNone(abi.shift_offset(layout(tables=(2,))))
        self.assertIsNone(abi.shift_offset(layout(tables=(11, 99))))
        shifted = layout(views=(0, 1, 2, 3, 4))
        self.assertIsNone(abi.shift_offset(shifted))
        self.assertEqual(abi.shift_offset(shifted, 20), 10)
        for bias, index, limit in ((2, 0, 12), (0, 12, 12), (0, -1, 1), (0, 0, (1 << 21) + 1)):
            with self.assertRaises(ValueError):
                abi.encode_shift(layout(), bias, index, limit)

    def test_independent_bias_decode_across_all_contiguous_allocations(self):
        # Each occupied pair stores a byte bias divided by four. Check all
        # four bias values and the last index of both supported heap sizes.
        for root in range(16):
            for raw in range(1, 17 - root):
                for uav in range(17 - raw - root):
                    x = layout(views=tuple(range(root)), tables=(11,) * raw,
                               uavs=tuple(range(16 - raw - uav, 16 - raw)))
                    if root + raw + uav > 5:
                        self.assertIsNone(abi.shift_offset(x))
                        continue
                    fields = set(range(root)) | set(range(16 - raw - uav, 16))
                    for base in range(4):
                        want = {i: (base + i) % 4 * 4 for i in fields}
                        bias = sum((value // 4) << (2 * i) for i, value in want.items())
                        for limit in (1_000_000, 1 << 21):
                            for slot in (0, 1, limit // 2, limit - 1):
                                word = abi.encode_shift(x, bias, slot, limit)
                                self.assertEqual((word >> (2 * root)) % (1 << 21), slot)
                                self.assertEqual({i: ((word >> (2 * i)) & 3) * 4 for i in fields}, want)


if __name__ == "__main__":
    unittest.main()
