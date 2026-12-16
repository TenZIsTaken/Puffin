from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_mirror_report as report


SEED = 517
HZ = 2_000_000
NAMES = ("direct", "split", "barrier", "fixed")
ROTATIONS = ("ABDC", "BCAD", "CDBA", "DACB")


def commands(cost):
    return ("patch_calls=%d patch_bytes=%d direct_calls=%d direct_bytes=%d "
            "device_calls=%d device_bytes=%d executes=%d barriers=%d") % cost


def simulated(mode="measure", blocks=1):
    """Purely synthetic records with a different high-latency epoch each pass."""
    rows = []
    timed = mode == "measure"
    if mode != "cpu":
        rows += ["adapter=Synthetic device",
                 f"device vendor=1 device=2 luid_high=-1 luid_low=3 queue=copy timestamp_hz={HZ if timed else 0}"]
    n = 0
    for profile in ("repeat", "sparse", "dense", "mixed"):
        digest, expected = report._reference(SEED, profile)
        rows.append(f"synthetic profile={profile} seed={SEED} sha256={digest} "
                    "objects=17 allocation_bytes=16973824 drains=6")
        for i, arm in enumerate(NAMES, 1):
            for epoch, forecast in enumerate(expected):
                rows.append(f"verified_plan profile={profile} arm={arm} epoch={epoch} events={forecast[0]} "
                            + commands(forecast[i]))
        for p, order in enumerate(ROTATIONS * (blocks if timed else 0), 1):
            for pos, letter in enumerate(order):
                i = "ABCD".index(letter) + 1
                for epoch, forecast in enumerate(expected):
                    ns = i * (100 * p + epoch + 1000 * (epoch == p % 6))
                    ticks = i * (32 + epoch + p)
                    rows.append(f"sample profile={profile} pass={p} position={pos} arm={NAMES[i-1]} "
                                f"epoch={epoch} cpu_ns={ns} thread_cycles={ns*4} copy_ticks={ticks} coarse=0 "
                                + commands(forecast[i]))
                    n += 1
    gpu = 0 if mode == "cpu" else 96 + n
    rows.append(f"pass mode={mode} seed={SEED} cpu_drains=96 gpu_drains={gpu} samples={n} coarse_samples=0")
    return ("\n".join(rows) + "\n").encode("ascii")


class MirrorReport(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.log = simulated()

    def reject(self, *pairs, raw=None, all_rows=False, **pins):
        data = self.log if raw is None else raw
        for before, after in pairs:
            self.assertIn(before, data)
            data = data.replace(before, after, -1 if all_rows else 1)
        with self.assertRaises(ValueError):
            report.parse(data, **pins)

    def test_generator_and_bypass_counts(self):
        mt = report._mt(5489)
        self.assertEqual([mt.getrandbits(32) for _ in range(3)], [3499211612, 581869302, 3890346734])
        _, plan = report._reference(SEED, "repeat")
        self.assertEqual(plan[0][0], 18)
        self.assertEqual(plan[0][1], (0, 0, 17, 16519635, 0, 0, 1, 0))
        self.assertEqual(plan[0][2], (14, 16253393, 3, 266242, 14, 16253393, 2, 0))
        self.assertEqual(plan[1][3], (1, 131209, 2, 69634, 15, 16384602, 1, 1))
        self.assertEqual(plan[2][4], (0, 0, 2, 69634, 15, 16384602, 1, 0))
        _, plan = report._reference(SEED, "mixed")
        self.assertEqual(plan[2][0], 18)
        self.assertEqual(plan[2][2][2:4], (3, 1642498))
        self.assertEqual(plan[3][2][2:4], (3, 2166793))

    def test_changed_runs_and_tail_clipping(self):
        old = bytes(34 * 4096 + 7)
        new = bytearray(old)
        self.assertEqual(report._patch(old, new), (0, 0))
        new[-1] = 1
        self.assertEqual(report._patch(old, new), (1, 7))
        self.assertEqual(report._fixed(old, new), (1, 7, 1, 34 * 4096))
        for k in range(0, 34, 3):
            new[k * 4096] = 2
        self.assertEqual(report._patch(old, new), (8, len(old) - 14 * 4096))
        self.assertEqual(report._fixed(old, new), (1, len(old), 0, 0))

    def test_whole_pass_before_median_and_separate_clocks(self):
        result = report.parse(self.log.replace(b"\n", b"\r\n"), seed=SEED, hz=HZ, blocks=1)
        self.assertEqual(len(result["observations"]), 384)
        self.assertEqual(result["observations"][0]["copy_ticks"], 33)
        repeat = result["profiles"]["repeat"]
        timing = repeat["timing"]
        self.assertEqual([s["position"] for s in timing["direct"]["passes"]], [0, 2, 3, 1])
        self.assertEqual([s["cpu_ns"] for s in timing["direct"]["passes"]], [1615, 2215, 2815, 3415])
        self.assertEqual(timing["direct"]["median"],
                         dict(cpu_ns=2515, thread_cycles=10060, copy_ticks=222, copy_ns=111000))
        self.assertEqual(timing["barrier"]["median_ratio_to_direct"]["cpu_ns"], 3)
        self.assertEqual(timing["fixed"]["median_ratio_to_direct"]["copy_ticks"], 4)
        self.assertEqual(repeat["per_pass"]["split"]["staging_bytes"], 16999014)
        for total in repeat["per_pass"].values():
            self.assertEqual(total["public_bytes"], 98790815)

    def test_other_modes_and_largest_block(self):
        for mode in ("cpu", "gpu"):
            result = report.parse(simulated(mode), mode=mode)
            self.assertEqual(result["observations"], [])
            self.assertNotIn("timing", result["profiles"]["sparse"])
            self.assertEqual(result["device"] is None, mode == "cpu")
            self.reject(raw=simulated(mode))
        result = report.parse(simulated(blocks=3), blocks=3)
        self.assertEqual(len(result["profiles"]["mixed"]["timing"]["fixed"]["passes"]), 12)
        self.assertEqual(len(result["observations"]), 1152)

    def test_missing_rows_extra_data_and_swaps(self):
        lines = self.log.splitlines(keepends=True)
        for index in (0, 1, 2, 3, 27, 52, -2, -1):
            with self.subTest(index=index):
                altered = list(lines)
                del altered[index]
                self.reject(raw=b"".join(altered))
        for index in (0, 2, 7, 26, 27, 84):
            altered = list(lines)
            altered[index], altered[index + 1] = altered[index + 1], altered[index]
            self.reject(raw=b"".join(altered))
        for data in (self.log + b"after\n", self.log[:-1], self.log + self.log,
                     self.log.replace(b"\n", b"\n\n", 1), b"\xff\n", b"x" * report.MAX_LOG + b"\n"):
            self.reject(raw=data)

    def test_summary_and_input_identity(self):
        for pins in (dict(mode="gpu"), dict(seed=0), dict(hz=HZ+1), dict(blocks=2)):
            self.reject(**pins)
        for before, after in [(b"cpu_drains=96", b"cpu_drains=95"), (b"gpu_drains=480", b"gpu_drains=479"),
                              (b"samples=384", b"samples=383"), (b"sha256=", b"sha256=1"),
                              (b"allocation_bytes=16973824", b"allocation_bytes=16973823"),
                              (b"seed=517", b"seed=516"), (b"coarse_samples=0", b"coarse_samples=1"),
                              (b"profile=sparse", b"profile=repeat"), (b"objects=17", b"objects=18")]:
            self.reject((before, after))

    def test_count_math_even_with_matching_manipulated_samples(self):
        for before, after in [(b"patch_calls=14", b"patch_calls=13"),
                              (b"direct_bytes=16519635", b"direct_bytes=16454236"),
                              (b"device_calls=15", b"device_calls=16"),
                              (b"patch_bytes=16253393", b"patch_bytes=16253394"),
                              (b"events=18", b"events=17"), (b"executes=2", b"executes=1"),
                              (b"barriers=1", b"barriers=0")]:
            self.reject((before, after), all_rows=True)
        # Conserve the public total but change the origins on every matching line.
        self.reject((b"direct_bytes=69634 device_calls=15 device_bytes=16384602",
                     b"direct_bytes=69633 device_calls=15 device_bytes=16384603"), all_rows=True)

    def test_sample_schema_and_balanced_order(self):
        for before, after in [(b"pass=1 position=0", b"pass=2 position=0"),
                              (b"position=2 arm=fixed", b"position=2 arm=barrier"),
                              (b"position=0 arm=direct", b"position=1 arm=direct"),
                              (b"epoch=0 cpu_ns=", b"epoch=1 cpu_ns="),
                              (b"coarse=0 patch_calls=0", b"coarse=0 patch_calls=1"),
                              (b"cpu_ns=100", b"cpu_ns=100 cpu_ns=100"),
                              (b"cpu_ns=100", b"cpu_ns=0100")]:
            self.reject((before, after))

    def test_counter_resolution_timing_and_device_failures(self):
        for before, after in [(b"cpu_ns=100", b"cpu_ns=0"), (b"cpu_ns=100", b"cpu_ns=9223372036854775808"),
                              (b"thread_cycles=400", b"thread_cycles=0"), (b"copy_ticks=33", b"copy_ticks=-1"),
                              (b"copy_ticks=33", b"copy_ticks=31"), (b"copy_ticks=33", b"copy_ticks=60000001"),
                              (b"coarse=0", b"coarse=1"), (b"queue=copy", b"queue=graphics"),
                              (b"timestamp_hz=2000000", b"timestamp_hz=0"), (b"vendor=1", b"vendor=0"),
                              (b"luid_high=-1", b"luid_high=-2147483649")]:
            self.reject((before, after))
        self.reject((b"timestamp_hz=0", b"timestamp_hz=1000000000"), raw=simulated("gpu"), mode="gpu")


if __name__ == "__main__":
    unittest.main()
