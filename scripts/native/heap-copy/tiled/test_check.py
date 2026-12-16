"""Synthetic checks. Optional --device-log tests immutable receipt bytes only."""

from pathlib import Path
import sys
from types import SimpleNamespace
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check as c


def fake():
    v, d, hz, qpc = c.base.HARDWARE
    ref = dict(manifest=["header"], image="9" * 64, negative_word=128,
               negative_tail=dict(list=22, words=13, omitted_dword=257, changed=1),
               allocated=dict(upload=128, default=32, readback=64))
    rows = [
        "header", "scatter_sha256=" + "a" * 64,
        f"vendor={v} device={d} luid_high=-1 luid_low=33 gpu_hz={hz} qpc_hz={qpc} upload=128 default=32 readback=64",
        "kernel=E sha256=" + "b" * 64, "packed_root_sha256=" + "c" * 64, "kernel=F sha256=" + "d" * 64,
        "negative=pass omitted_dword=128 changed=1",
        "negative_tail=pass list=22 words=13 omitted_dword=257 changed=1",
    ]
    rows.extend(f"verified={a} lists=32 bytes={33*c.WIDTH} final_sha256={ref['image']}" for a in "BDEF")
    for number, order in enumerate(("BDEF", "BDFE", "DEBF", "EFDB", "FBED"), -1):
        for slot, arm in enumerate(order):
            record = 15000 if arm == "F" else 10000
            rows.append(f"round={number} slot={slot} arm={arm} record_qpc={record} "
                        f"submit_wait_qpc=20000 gpu_ticks=1000000 checked={c.WIDTH}")
    rows.append("complete=1 timed=16")
    return rows, ref


class Checker(unittest.TestCase):
    def test_terminal_tiling_and_poisoned_word(self):
        short = SimpleNamespace(src=1, at=0, offset=12, size=92)
        long = SimpleNamespace(src=2, at=100, offset=8, size=16384 + 12)
        rows = [short, long]
        totals, lists, bad = c.vector_plan([(13, 0, rows, rows, [short])])
        self.assertEqual(lists[0]["packed_groups"], 9)
        self.assertEqual((totals["E"]["groups"], totals["E"]["tails"]), (3, 0))
        self.assertEqual((totals["F"]["vacant_tiles"], totals["F"]["tails"]), (3, 1))
        for t in totals.values():
            self.assertEqual((t["vectors"], t["unaligned_vectors"], t["scalar_words"]), (1024, 1024, 26))
        self.assertEqual((bad["list"], bad["words"], bad["omitted_dword"]),
                         (13, 3, (c.base.GUARD + long.at + long.size) // 4 - 1))
        long.at += 1
        with self.assertRaises(ValueError):
            c.vector_plan([(13, 0, rows, rows, [short])])

    def test_full_schedule_and_adverse_result(self):
        rows, ref = fake()
        parsed = c.parse(rows, ref, "time", pins={"e": "b" * 64})
        self.assertEqual(len(parsed["warmup"]), 4)
        result = c.summary(parsed["measured"])
        self.assertEqual(len(result["record"]["paired"]), 6)
        self.assertEqual(result["serialized"]["paired"]["F_vs_D"]["delta_us"], [500] * 4)
        self.assertEqual(result["gpu"]["paired"]["E_vs_B"]["ties"], 4)
        gpu = c.parse(rows[:12] + ["complete=1 timed=0"], ref, "gpu")
        self.assertFalse(gpu["measured"])

    def test_inputs_negative_checks_and_sample_order(self):
        rows, ref = fake()
        for i, old, new in [
            (0, "header", "altered"), (1, "a" * 64, "0" * 64), (2, "readback=64", "readback=65"),
            (3, "b" * 64, "a" * 64), (4, "packed_root", "untrusted"), (5, "F ", "E "),
            (6, "128", "127"), (7, "257", "258"), (7, "words=13", "words=12"),
            (7, "changed=1", "changed=0"), (7, "list=22", "list=23"), (8, "lists=32", "lists=33"),
            (9, "9" * 64, "a" * 64), (10, "verified=E", "verified=F"), (11, "bytes=", "bytes=0"),
            (12, "round=-1", "round=0"), (16, "slot=0", "slot=1"), (18, "arm=F", "arm=E"),
            (19, "1000000", "3000000"), (20, "checked=", "checked=0"), (21, "20000", "9"),
            (-1, "timed=16", "timed=20"),
        ]:
            with self.subTest(row=i, mutation=old):
                altered = rows.copy()
                self.assertIn(old, altered[i])
                altered[i] = altered[i].replace(old, new)
                with self.assertRaises(ValueError):
                    c.parse(altered, ref, "time")
        for bad in [rows[1:], rows[:-1], rows + rows[-1:], rows[:18] + rows[18:20][::-1] + rows[20:]]:
            with self.assertRaises(ValueError):
                c.parse(bad, ref, "time")
        with self.assertRaises(ValueError):
            c.parse(rows, ref, "time", pins={"f": "a" * 64})
        with self.assertRaises(ValueError):
            c.parse(rows, ref, "time", control={"shader": "a" * 64, "luid": [0, 33]})

    def test_arbitrary_warnings_or_nulls(self):
        rows, _ = fake()
        rows[4] = "packed_root_sha256=" + c.CODE["root"]
        rows[5] = "kernel=F sha256=" + c.CODE["f"]
        for junk in ["", "\0", "warning X4000\r\n" * 3 + "\0"]:
            altered = rows.copy()
            altered[5] = junk + rows[5]
            with self.assertRaises(ValueError):
                c.device_lines(("\r\n".join(altered) + "\r\n").encode(), 1)

    def test_runtime_shader_is_strict_and_warning_free(self):
        rows, ref = fake()
        expected = {**c.CODE, "f": c.INTEGRATED_SHADER}
        for i, key in enumerate(("scalar", "e", "root", "f")):
            pos = (1, 3, 4, 5)[i]
            rows[pos] = rows[pos][:-64] + expected[key]
        sealed = ("\r\n".join(rows) + "\r\n").encode()
        c.parse(c.base.lines(sealed), ref, "time", pins=expected)
        for replacement in [c.CODE["f"], "0" * 64, "\x00" + c.INTEGRATED_SHADER,
                            "warning X4000\r\n" + c.INTEGRATED_SHADER]:
            with self.subTest(replacement=replacement), self.assertRaises(ValueError):
                data = sealed.replace(c.INTEGRATED_SHADER.encode(), replacement.encode())
                c.parse(c.base.lines(data), ref, "time", pins=expected)
        with self.assertRaises(ValueError):
            c.parse(c.base.lines(sealed), ref, "time", pins=c.CODE)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--device-log":
        data = c.base.read(sys.argv[2], "47f8be7ce913d6f0959c2272d4b4e7b63ea1e4c49459cf9415e216bbc687b811", 65536)
        del sys.argv[1:]

        class Archived(unittest.TestCase):
            def test_only_exact_compiler_output_at_exact_boundary(self):
                self.assertEqual(len(c.device_lines(data, 38)), 70)
                end = data.index(b"\x00") + 1
                block = data[end-398:end]
                for replacement in [b"", b"\0", block * 2, block[:-1], block[:-1] + b"\0\0",
                                    block.replace(b"X4000", b"X4001", 1), block[1:],
                                    block.replace(b"read_one", b"read_two", 1)]:
                    with self.assertRaises(ValueError):
                        c.device_lines(data.replace(block, replacement), 38)
                for misplaced in [data.replace(b"cpu=", b"\0cpu="), data.replace(b"verified=B", b"\0verified=B"),
                                  data.replace(b"list=13", b"warning X4000\r\nlist=13", 1)]:
                    with self.assertRaises(ValueError):
                        c.device_lines(misplaced, 38)

    unittest.main()
