import itertools
from datetime import datetime
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_footprint as fp


ACCOUNT = (
    "the layer's memory on the host device, MB: on the card 132: "
    "bind scratch, tables 7, streamed textures 60 (kept mip textures 15), title memory copies 40; "
    "free in the layer's heaps there 24 (of it in the streamed textures' heaps 19); "
    "in the PC's memory 530: upload, staging 416, read-backs 4; free in the layer's heaps there 109; "
    "the system's count: the card's own memory in use 151 of a budget of 300, "
    "the PC's shared with the card in use 528 of 700; on the card and in no pool (system): 18; "
    "the title's write-combined heap: 72 of 80 handed out, its largest allocation 6, committed for it 73 (at most 76)"
)


def record(heaps, used, empty, largest):
    return dict(heaps=heaps, grows=heaps, capacity_kib=heaps * fp.BLOCK,
                free_kib=heaps * fp.BLOCK - used, empty_kib=empty, largest_kib=largest)


def group(sec):
    stamp = f"2026-01-01T00:00:{sec:02}.123450Z  INFO "
    lines = [stamp + "larp_gpu::hostmem: " + ACCOUNT]
    for kind, row in (("upload", record(4, 360 * 1024, fp.BLOCK, fp.BLOCK)),
                      ("shared", record(1, 1024, 0, 127 * 1024)),
                      ("readback", record(1, 1024, 0, 127 * 1024))):
        text = " ".join(f"{k}={v}" for k, v in row.items())
        lines.append(stamp + f'larp_gpu::hostmem: host buffer heap space kind="{kind}" ' + text)
    lines.extend([
        stamp + "larp_gpu::hostmem: shader and mip caches containers=3 source_mb=10 translations=5 "
        "translated_mb=1 idle_reads_mb=2 hits=4 misses=6",
        stamp + "larp_gpu::hostmem: title memory copies slab_live_mb=10 slab_kept_mb=16 "
        "owned_mb=28 taken_mb=24 uploaded_mb=6",
        stamp + "larp_gpu::cardmem: card buffer heap space buffer_heaps=2 buffer_grows=2 "
        "buffer_capacity_kib=262144 buffer_free_kib=4096 buffer_empty_kib=0 buffer_largest_kib=2048",
    ])
    return lines


class LedgerTests(unittest.TestCase):
    def test_subset_and_floor_accounting(self):
        row = fp.account(ACCOUNT)
        self.assertEqual((row["card_total"], row["card_streamed"], row["card_kept_subset"]), (132, 60, 15))
        self.assertEqual((row["card_free_other"], row["card_floor_carry"], row["pc_floor_carry"]), (5, 1, 1))
        self.assertEqual((row["pc_upload"], row["card_bind"], row["pc_diagnostics"]), (416, 7, 0))
        self.assertEqual((row["local_difference"], row["nonlocal_difference"]), (18, -2))
        negative = ACCOUNT.replace("151 of", "130 of").replace("(system): 18", "(system): -1")
        self.assertEqual(fp.account(negative)["local_difference"], -1)

    def test_malformed_or_duplicated_subsets_are_rejected(self):
        for bad in (ACCOUNT.replace("132:", "1310:"), ACCOUNT.replace("textures 15", "textures 65"),
                    ACCOUNT.replace("bind scratch, tables 7", "bind scratch, tables 7, bind scratch, tables 0"),
                    ACCOUNT.replace("109;", "111;"), ACCOUNT.replace("(system): 18", "(system): 20")):
            with self.assertRaises(ValueError):
                fp.account(bad)

    def test_grouping_keeps_distinct_ledgers_and_excludes_end(self):
        start, end = datetime(2026, 1, 1), datetime(2026, 1, 1, 0, 0, 25)
        reports, card = fp.extract(group(2) + group(12) + group(25), start, end)
        self.assertEqual((len(reports), len(card)), (2, 2))
        row = reports[0][1]
        self.assertEqual((row["cpu_cache_floor"], row["shadow_total_floor"], row["shadow_other_owned"]),
                         (13, 34, 4))
        self.assertEqual((row["upload_occupied"], row["pc_upload"], row["slab_unused"]), (360, 416, 6))
        self.assertEqual(card[0][1]["occupied"], 252)
        for problem in (group(2)[:-3], group(2) + group(2)[1:2], group(2)[:3] + group(2)[4:]):
            with self.assertRaises(ValueError):
                fp.extract(problem + group(12), start, end)

    def test_reserve_threshold_moves_at_exactly_one_allocation_quantum(self):
        rows = [(0, fp.heap(record(6, 448 * 1024, 2 * fp.BLOCK, fp.BLOCK), True))]
        self.assertEqual(fp.floor_model(rows, "", fp.RESERVE)["sampled_capacity_floor_mib"], 512)
        rows.append((1, fp.heap(record(6, 448 * 1024 + 64, fp.BLOCK, fp.BLOCK), True)))
        result = fp.floor_model(rows, "", fp.RESERVE)
        self.assertEqual(result["sampled_capacity_floor_mib"], 640)
        self.assertEqual(result["reduction_to_lower_tier_mib"], 0.0625)
        self.assertEqual(result["samples_above_lower_tier"], 1)
        self.assertEqual(result["samples_with_second_empty"], 1)
        self.assertEqual(fp.floor_model(rows, "", 0)["sampled_capacity_floor_mib"], 512)

    def test_exhaustive_small_hole_layouts_bound_sparse_heap(self):
        # Three heaps of four cells. Use the individual bitmaps as the
        # oracle and give the model only the aggregates emitted by Puffin.
        for maps in itertools.product(range(16), repeat=3):
            bits = [f"{mask:04b}" for mask in maps]
            used = [s.count("1") * 32 for s in bits]
            longest = max(len(run) for s in bits for run in s.split("1")) * 32
            row = fp.heap(record(3, sum(used) * 1024, used.count(0) * fp.BLOCK, longest * 1024), True)
            self.assertLessEqual(min(used), row["sparsest_occupied_upper"])
            self.assertLessEqual(sum(sorted(used)[:2]), row["two_sparsest_occupied_upper"])
            self.assertEqual(row["free_in_used"], sum(128 - v for v in used if v))
            self.assertEqual(row["room_after_one_release"], 256 - sum(used))
            self.assertEqual(row["pinned_excess"], 128 * (3 - used.count(0) - (sum(used) + 127) // 128))

    def test_incompatible_heap_geometry_and_torn_counters_fail(self):
        for row in (record(2, 1, 0, 0), record(1, 32 * 1024, fp.BLOCK, fp.BLOCK),
                    record(2, fp.BLOCK, 0, fp.BLOCK), record(2, 0, fp.BLOCK, fp.BLOCK)):
            with self.assertRaises(ValueError):
                fp.heap(row, True)
        with self.assertRaises(ValueError):
            fp.counters("foo=1 foo=1", "foo")


if __name__ == "__main__":
    unittest.main()
