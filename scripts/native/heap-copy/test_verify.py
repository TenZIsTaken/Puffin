"""Synthetic receipt rejections and oracle checks. No captured data needed."""

from hashlib import sha256
import importlib.util
from pathlib import Path
import struct
import unittest


spec = importlib.util.spec_from_file_location("heap_copy_verify", Path(__file__).with_name("verify.py"))
v = importlib.util.module_from_spec(spec)
spec.loader.exec_module(v)

REF = dict(manifest=["synthetic CPU declaration"], image="8" * 64, negative_word=26790,
           allocated=dict(upload=1078067200, default=178388992, readback=178454528))


def receipt(timed):
    rows = [
        "synthetic CPU declaration",
        "scatter_sha256=" + "1" * 64,
        "vendor=4318 device=11269 luid_high=-1 luid_low=12345 gpu_hz=1000000000 qpc_hz=10000000 "
        "upload=1078067200 default=178388992 readback=178454528",
        "negative=pass omitted_dword=26790 changed=1",
    ]
    for arm in "ABCD":
        rows.append(f"verified={arm} lists=32 bytes=5886312960 final_sha256=" + "8" * 64)
    if timed:
        for number, order in enumerate(("ABCD", "ABDC", "BCAD", "CDBA", "DACB"), -1):
            for slot, arm in enumerate(order):
                factor = 100 if number == -1 else (1 if arm == "A" else 2)
                rec = (1000 + number * 10) * factor
                gpu = (2000000 - 1000 * slot) * factor
                rows.append(f"round={number} slot={slot} arm={arm} record_qpc={rec} "
                            f"submit_wait_qpc={30000 * factor} gpu_ticks={gpu} checked=178373120")
    rows.append(f"complete=1 timed={16 if timed else 0}")
    return rows


class Tests(unittest.TestCase):
    def test_full_payload_model_on_small_independent_dwords(self):
        def scalar(x):
            x = ((x ^ (x >> 16)) * 2146121005) % 2**32
            x = ((x ^ (x >> 15)) * 2221713035) % 2**32
            return x ^ (x >> 16)

        seed = 0xFFFFFFFF
        words = [scalar(i) for i in range(32770)]
        # Independent explicit raw rows. A second writer takes one DWORD
        # in the middle. Winning maps split the earlier source in two.
        mask = ((13 * 2654435769) % 2**32) ^ seed
        words[16384] = scalar(mask ^ 0x01000000 ^ 7)
        words[16385] = scalar(mask ^ 0x02000000 ^ 5)
        words[16386] = scalar(mask ^ 0x01000000 ^ 9)
        expected = sha256(struct.pack("<32770I", *words)).hexdigest()
        row = v.trace.Row
        winning = [row(0, 0, 1, 0, 28, 4), row(0, 0, 2, 4, 20, 4), row(0, 0, 1, 8, 36, 4)]
        groups = [(13, 0, [], winning, winning)]
        self.assertEqual(v.image_digest(groups, seed, len(words) * 4), expected)
        self.assertNotEqual(v.image_digest(groups, seed - 1, len(words) * 4), expected)
        with self.assertRaises(ValueError):
            v.omitted(groups[0], seed)
        tiny = [row(0, 0, 2, 8, 36, 4), row(0, 0, 1, 16, 24, 8), row(0, 0, 2, 64, 44, 92)]
        self.assertEqual(v.omitted((13, 0, [], [], tiny), seed), 16384 + (64 + 92) // 4 - 1)

    def test_hash_and_complete_lines(self):
        raw = b"one\r\ntwo\r\n"
        digest = sha256(raw).hexdigest()
        self.assertEqual(v.lines(v.pinned(raw, digest.upper(), "test")), ["one", "two"])
        with self.assertRaises(ValueError):
            v.pinned(raw[:-1], digest, "test")
        for malformed in (b"\x00\n", b"line", b"\n", b"\xff\n", b"a\nb\r\n", b"\t\n", b"a\n\n"):
            with self.subTest(raw=malformed), self.assertRaises(ValueError):
                v.lines(malformed)

    def test_correctness_only_and_optional_pins(self):
        result = v.parse(receipt(False), REF, "gpu", shader="1" * 64, luid=(-1, 12345))
        self.assertTrue(result["shader_pinned"] and result["luid_pinned"])
        self.assertEqual(result["measured"], [])
        for kwargs in (dict(shader="2" * 64), dict(luid=(-1, 1)), dict(hardware=(1, 2, 3, 4))):
            with self.subTest(kwargs=kwargs), self.assertRaises(ValueError):
                v.parse(receipt(False), REF, "gpu", **kwargs)
        for timed, mode in ((False, "time"), (True, "gpu"), (False, "unknown")):
            with self.assertRaises(ValueError):
                v.parse(receipt(timed), REF, mode)

    def test_all_timings_and_paired_statistics(self):
        result = v.parse(receipt(True), REF, "time")
        self.assertEqual(len(result["warmup"]), 4)
        self.assertEqual(len(result["measured"]), 16)
        stats = v.summarize(result["measured"])
        self.assertEqual(stats["record"]["sweep_us"]["A"]["median"], 101.5)
        self.assertEqual(stats["serialized"]["sweep_us"]["B"]["median"], 6203.0)
        pair = stats["serialized"]["paired"]["B_vs_A"]
        self.assertEqual(pair["delta_pct"], [100] * 4)
        self.assertEqual(pair["median_delta_us"], 3101.5)
        self.assertEqual(pair["lower"], 0)
        low, high = pair["median_pct_two_tick_sensitivity"]
        self.assertLess(low, 100)
        self.assertGreater(high, 100)
        self.assertEqual(pair["variant_before_control"], [False, True, True, False])
        self.assertEqual(stats["record"]["paired"]["D_vs_C"]["ties"], 4)
        self.assertEqual(stats["gpu"]["sweep_us"]["A"]["median"], 1998.5)
        result["measured"][1]["sweep_us"]["record"] = 1e6
        check = v.summarize(result["measured"])["record"]["paired"]["B_vs_A"]
        self.assertGreater(check["range_pct"]["max"], 10000)
        self.assertEqual(check["leave_one_round_out_median_pct"]["max"], 100)
        with self.assertRaises(ValueError):
            v.summarize(result["measured"][1:])

    def test_mandatory_records_and_order(self):
        rows = receipt(True)
        for i in range(len(rows)):
            with self.subTest(i=i), self.assertRaises(ValueError):
                v.parse(rows[:i] + rows[i + 1:], REF, "time")
            with self.subTest(i=i), self.assertRaises(ValueError):
                v.parse(rows[:i] + [rows[i]] + rows[i:], REF, "time")
            if i:
                swapped = rows.copy()
                swapped[i], swapped[i - 1] = swapped[i - 1], swapped[i]
                with self.subTest(i=i), self.assertRaises(ValueError):
                    v.parse(swapped, REF, "time")

    def test_field_mutations(self):
        for i, old, new in [
            (0, "CPU", "wrong"), (1, "1" * 64, "0" * 64), (1, "1" * 64, "z" * 64),
            (2, "4318", "4319"), (2, "11269", "1"), (2, "-1", "-2147483649"),
            (2, "12345", "4294967296"), (2, "1000000000", "999999999"),
            (2, "qpc_hz=10000000", "qpc_hz=1000000"), (2, "1078067200", "1078067201"),
            (2, "178388992", "1"), (2, "178454528", "0"),
            (3, "pass", "fail"), (3, "26790", "26791"), (3, "changed=1", "changed=0"),
            (4, "lists=32", "lists=31"), (5, "5886312960", "1"), (6, "8" * 64, "0" * 64),
            (7, "verified=D", "verified=A"), (8, "round=-1", "round=0"),
            (12, "arm=A", "arm=B"), (12, "slot=0", "slot=01"), (12, "round=0", "round=-1"),
            (12, "record_qpc=1000", "record_qpc=0"), (12, "record_qpc=1000", "record_qpc=99"),
            (12, "record_qpc=1000", "record_qpc=300000000"),
            (12, "submit_wait_qpc=30000", "submit_wait_qpc=1"),
            (12, "gpu_ticks=2000000", "gpu_ticks=3000400"),
            (12, "gpu_ticks=2000000", "gpu_ticks=-1"), (12, "178373120", "178373119"),
            (27, "checked=", "partial="), (28, "timed=16", "timed=15"),
        ]:
            rows = receipt(True)
            self.assertIn(old, rows[i])
            rows[i] = rows[i].replace(old, new)
            with self.subTest(field=old, mutation=new), self.assertRaises(ValueError):
                v.parse(rows, REF, "time")


if __name__ == "__main__":
    unittest.main()
