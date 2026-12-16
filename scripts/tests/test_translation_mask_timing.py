"""Isolated receipt and arithmetic checks. No DXC, device or native runner."""
from hashlib import sha256
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_mask_timing as check


ORDERS = ("ABC", "CBA", "BCA", "ACB", "CAB", "BAC")
GPU_START, QPC_START = 2**56 + 1, 2**55 + 3
CORE = "a71b" * 16


def receipt(rows, ending="\r\n"):
    return (ending.join(rows) + ending).encode("ascii")


def pins(cpu):
    return dict(cpu_sha256=sha256(cpu).hexdigest(), core_sha256=CORE, gpu_hz=125000000,
                qpc_hz=2500000, adapter="10de:2c05")


def fixture():
    # Use artificial shader and SDK pins. Only the deterministic geometry
    # and package-independent expected data come from the Python oracle.
    cpu = [f"shader=cs{a}{t} sha256=" + str(2*a+t) * 64 for a in range(3) for t in range(2)]
    cpu.extend(check.oracle_lines())
    cpu.append("cpu_complete=1 jobs=32")
    prefix = cpu + ["adapter=10de:2c05 wave=32 gpu_hz=125000000",
                    f"agility=620 core_sha256={CORE} qpc_hz=2500000"]
    for i in range(32):
        words, invocations = (175128, 256) if i < 24 else (98328, 8192)
        output = cpu[12+i][-64:]
        prefix.append(f"checked={i} order={ORDERS[i % 6]} fence={2+i} invocations={invocations} "
                      f"verified_words={words} sha256={output}")
    prefix.append("preflight_words=4989696 complete=1")
    result = prefix.copy()
    gpu, qpc = GPU_START, QPC_START
    for block in range(12):
        for d in ((1, 0) if block % 2 else (0, 1)):
            order = ORDERS[(block + 3*d) % 6]
            first_is_null = (block >= 6) != (d == 1)
            for null in (first_is_null, not first_is_null):
                stamps = []
                case = len(result) - len(prefix)
                for pos, arm in enumerate(order):
                    duration = (2, 4, 9)[pos] if null else dict(A=4, B=3, C=6)[arm]
                    if not null and d == 0 and arm == "B" and block == 11:
                        duration = 37  # A single loss reverses the totals.
                    stamps.extend((gpu, gpu + 500 * duration))
                    gpu = stamps[-1] + pos
                ticks = ",".join(map(str, stamps))
                actual = "AAA" if null else order
                result.append(f"sample={case} block={block} domain={d} control={int(null)} "
                              f"order={order} actual={actual} fence={case+34} ticks={ticks} "
                              f"qpc={qpc},{qpc+25},{qpc+3025} verified_words=393312")
                qpc += 3030
    result.append("timed_words=18878976 blocks=48 dispatches=576 complete=1")
    return receipt(cpu, "\n"), receipt(prefix), receipt(result)


class Timing(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.cpu, cls.prefix, cls.raw = fixture()
        cls.pins = pins(cls.cpu)

    def test_independent_oracle_and_prefix(self):
        oracle = receipt(check.oracle_lines(), "\n")
        self.assertEqual(sha256(oracle).hexdigest(),
                         "0afe27fa791ac4b18ceb98a4823de3c42d7298277bdcc02db29dce7619040051")
        r = check.verify_preflight(self.prefix, self.cpu, **self.pins)
        self.assertEqual((r["mode"], r["preflight_words"], r["last_fence"]), ("verify", 4989696, 33))
        self.assertEqual(len(r["inputs"]), 6)
        self.assertEqual(len(r["shaders"]), 6)
        self.assertEqual(len(r["cases"]), 32)
        self.assertEqual(len(set(x["sha256"] for x in r["cases"][:16])), 1)
        self.assertEqual([x["visits"] for x in r["cases"][22:]], [0, 315] + [681]*4 + [21154]*4)
        self.assertEqual([x["used"] for x in r["cases"][24:]], [0, 99]*2 + [0, 2916]*2)

    def test_spike_signed_totals_all_A_order_and_large_clock_arithmetic(self):
        r = check.audit(self.raw, self.cpu, **self.pins)
        self.assertEqual((r["last_fence"], r["timed_words"]), (81, 18878976))
        self.assertEqual([s["sample"] for s in r["samples"]], list(range(48)))
        first = r["samples"][0]
        self.assertEqual(first["ticks"][0], str(GPU_START))
        self.assertEqual(first["qpc"][0], str(QPC_START))
        self.assertEqual(first["untimed_gpu_gap_ticks"], 1)
        self.assertEqual((first["record_us"], first["execute_to_fence_us"]), (10, 1200))
        self.assertEqual(first["us_per_dispatch"], dict(A=4, B=3, C=6))
        self.assertEqual(r["clock_warnings"], [])
        for name, group in r["domains"].items():
            null = group["all_A_positions"]
            self.assertEqual([p["median"] for p in null["position_us_per_dispatch"]], [2, 4, 9])
            self.assertEqual(null["max_min_position_median_ratio"], 4.5)
            self.assertEqual(group["control_first"].count(True), 6)
            self.assertEqual(len(group["paired_ratio_over_all_A_ratio"]["CA"]), 12)
            real = group["treatments"]
            self.assertEqual(real["paired"]["CA"]["higher"], 12)
            ba = real["paired"]["BA"]
            self.assertEqual(ba["distribution"]["median"], 0.75)
            self.assertEqual(ba["lower"], 11 if name == "sparse" else 12)
            self.assertTrue(all(len(x) == 2 for x in ba["by_order"].values()))
        adverse = r["domains"]["sparse"]["treatments"]["paired"]["BA"]
        self.assertEqual(adverse["delta_ticks"], [-500]*11 + [16500])
        self.assertGreater(adverse["ratio_of_totals"], 1)
        self.assertEqual(adverse["higher"], 1)

    def test_independent_frequencies_are_required_and_clock_diagnostics_keep_the_row(self):
        for key, changed in (("gpu_hz", 125000001), ("gpu_hz", True), ("qpc_hz", 1.0),
                             ("qpc_hz", 0), ("qpc_hz", 2500001), ("adapter", "1002:2c05"),
                             ("core_sha256", "f"*64), ("cpu_sha256", "d"*64),
                             ("agility", 619), ("wave", 64)):
            with self.subTest(key=key, value=changed), self.assertRaises(ValueError):
                check.audit(self.raw, self.cpu, **{**self.pins, key: changed})
        odd = self.raw.replace(str(QPC_START + 3025).encode(), str(QPC_START + 26).encode(), 1)
        report = check.audit(odd, self.cpu, **self.pins)
        self.assertEqual(report["clock_warnings"], [0])
        self.assertEqual(len(report["samples"]), 48)

    def test_reject_untrusted_or_simultaneously_mutated_cpu_evidence(self):
        different = self.cpu.replace(b"0" * 64, b"f" * 64, 1)
        with self.assertRaises(ValueError):
            check.audit(self.raw, different, **pins(different))
        for before, after in ((b"0"*64, b"1"*64), (b"cs00", b"cs10"),
                              (b"bytes=278720", b"bytes=278721"), (b"trace=1", b"trace=0"),
                              (b"groups=256", b"groups=257"), (b"skip84=22", b"skip84=21"),
                              (b"arm260=65", b"arm260=66"), (b"used=42", b"used=0"),
                              (b"visits=681", b"visits=682"), (b"45f7d0d5", b"f5f7d0d5")):
            self.assertIn(before, self.cpu)
            cpu = self.cpu.replace(before, after)
            with self.subTest(field=before), self.assertRaises(ValueError):
                check.audit(self.raw.replace(before, after), cpu, **pins(cpu))

    def test_reject_malformed_widths_gaps_order_fence_words_and_completion(self):
        for before, after in (
            ("fence=2 ", "fence=1 "), ("checked=0 ", "checked=1 "),
            ("invocations=256", "invocations=255"), ("verified_words=98328", "verified_words=98329"),
            ("preflight_words=4989696", "preflight_words=4989697"),
            ("sample=0 ", "sample=1 "), ("block=0 ", "block=1 "), ("domain=1", "domain=2"),
            ("control=1", "control=0"), ("order=ABC actual=ABC", "order=CBA actual=CBA"),
            ("actual=AAA", "actual=ABC"), ("fence=34 ", "fence=35 "),
            ("verified_words=393312", "verified_words=393313"),
            ("timed_words=18878976", "timed_words=18878975"), ("dispatches=576", "dispatches=575"),
            ("ticks=", "ticks=1,"), ("qpc=", "qpc=1,"),
            (str(GPU_START), "0" + str(GPU_START)), (str(GPU_START), str(2**64)),
            (str(GPU_START + 2000), str(GPU_START)), (str(QPC_START + 25), str(QPC_START)),
            (str(QPC_START), "0"),
            (str(QPC_START + 3030), str(QPC_START + 3024)), (str(QPC_START), str(2**63)),
            (str(GPU_START + 6503), str(GPU_START + 6500)),
        ):
            self.assertIn(before.encode(), self.raw)
            with self.subTest(field=before), self.assertRaises(ValueError):
                check.audit(self.raw.replace(before.encode(), after.encode(), 1), self.cpu, **self.pins)
        with self.assertRaises(ValueError):
            check.verify_preflight(self.raw, self.cpu, **self.pins)
        for broken in (self.prefix, self.raw[:-1], self.raw + b"phase=A\n", self.raw + b"\n",
                       self.raw.replace(b"\r\n", b"\n", 1), b"\xff" + self.raw, self.raw * 20):
            with self.assertRaises(ValueError):
                check.audit(broken, self.cpu, **self.pins)


if __name__ == "__main__":
    unittest.main()
