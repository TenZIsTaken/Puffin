import os
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_select_timing as timing


STRIDE_IMAGES = ("exact_frames=48 pixels_each=32768 sha256="
                 "714e2ac3544c1d6170df814b5e01e0ff0bef3064a4b3a4d1f3758f732b2b5002")
STRIDE_CONTROL = "b8a02295b5de47b29060cff4436543a8574fd7891bafdeeced5f138169e64f5a"
STRIDE_CANDIDATE = "80056be31e9f22f0edae82a24e9616e9fe11e9bdf00a88a82a83d841ed29fe5a"
STRIDE_NATIVE = "7fe28ef1953deca4fd2073eef3b55bf4acae3c2e7ca2739d8b19b63aac904734"


def stride_data():
    # Build an independent schedule with distinct long / short costs.
    # Large first/last-case delays must contribute to both means and ratios.
    lines = [
        "cpu_pixels=524288 exact_uint4=1",
        "adapter=10de:2c05 wave=32 gpu_hz=1000000000",
        "pipeline=0 bytes=4486 sha256=" + STRIDE_CONTROL,
        "pipeline=1 bytes=4982 sha256=" + STRIDE_CANDIDATE,
        "pipeline=2 bytes=5872 sha256=" + STRIDE_NATIVE,
        STRIDE_IMAGES,
    ]
    spikes = {(0, 7, 0): 15000, (3, 8, 1): 17500, (5, 15, 2): 5600}
    tick = 1_797_397_615_147_914_751
    for block, sequence in enumerate(("012", "120", "201", "210", "102", "021")):
        for group in range(16):
            case = (group + 5*block) % 16
            ns = (3000, 3600, 4000) if case < 8 else (2000, 2500, 2800)
            for i, arm in enumerate(map(int, sequence)):
                end = tick + 32*spikes.get((block, case, arm), ns[arm])
                lines.append(f"block={block} slot={3*group+i} case={case} arm={arm}"
                             f" draws=32 from={tick} to={end}")
                tick = end + 23  # Exclude untimed gaps.
    return "\r\n".join(lines + [STRIDE_IMAGES, "complete", ""]).encode()


def data():
    lines = [
        "cpu_pixels=524288 exact_uint4=1",
        "adapter=10de:2c05 wave=32 gpu_hz=1000000",
        "pipeline=0 bytes=13998 sha256=" + timing.CONTROL,
        "pipeline=1 bytes=5222 sha256=" + timing.CANDIDATE,
        "pipeline=2 bytes=1122 sha256=" + "7" * 64,
        timing.VERIFIED,
    ]
    tick = 10
    for b, order in enumerate(timing.ORDERS):
        for slot in range(48):
            a = order[slot % 3]
            n = (slot // 3 + b * 5) % 16
            end = tick + 32 * (6, 3, 2)[a]
            lines.append(f"block={b} slot={slot} case={n} arm={a} draws=32 from={tick} to={end}")
            tick = end
    return "\r\n".join(lines + [timing.VERIFIED, "complete"]).encode()


class Timing(unittest.TestCase):
    def test_account_every_draw(self):
        groups = timing.audit(data())["groups"]
        self.assertEqual(sum(g["us_per_draw"]["control"]["n"] for g in groups.values()), 96)
        for group in groups.values():
            self.assertEqual(group["us_per_draw"]["candidate"]["median"], 3)
            self.assertEqual(group["block_ratios"]["candidate_control"], [0.5] * 6)
            self.assertEqual(group["block_ratios"]["candidate_native"], [1.5] * 6)

    def test_no_incomplete_or_substituted_run(self):
        buf = data()
        for a, b in ((b"arm=0", b"arm=1"), (b"case=0", b"case=1"), (b"slot=1", b"slot=0"),
                     (b"block=2", b"block=0"), (b"draws=32", b"draws=31"), (b"to=202", b"to=9"),
                     (b"from=202", b"from=20"), (b"exact_frames=48", b"exact_frames=47"),
                     (b"2c05", b"2c06"), (b"complete", b""), (b"13998", b"13997"),
                     (b"7" * 64, timing.CONTROL.encode())):
            self.assertIn(a, buf)
            with self.subTest(field=a), self.assertRaises(ValueError):
                timing.audit(buf.replace(a, b, 1))


class GuardedStrideTiming(unittest.TestCase):
    def test_case_domains_keep_all_intervals_and_heavy_tails(self):
        report = timing.audit(stride_data(), stride=True)
        self.assertEqual(report["native_sha256"], STRIDE_NATIVE)
        self.assertEqual(set(report["groups"]), {"long_views", "short_views"})
        for name, costs, spikes in (
                ("long_views", (3, 3.6, 4), (15, 3.6, 4)),
                ("short_views", (2, 2.5, 2.8), (2, 17.5, 5.6))):
            stats = report["groups"][name]["us_per_draw"]
            self.assertEqual(set(stats), {"control", "candidate", "native"})
            for arm, typical, high in zip(("control", "candidate", "native"), costs, spikes):
                with self.subTest(domain=name, arm=arm):
                    row = stats[arm]
                    self.assertEqual(row["n"], 48)
                    self.assertAlmostEqual(row["low"], typical)
                    self.assertAlmostEqual(row["median"], typical)
                    self.assertAlmostEqual(row["high"], high)
                    self.assertAlmostEqual(row["mean"], (47*typical + high)/48)

    def test_ratios_use_sums_of_eight_cases_in_each_permutation(self):
        groups = timing.audit(stride_data(), stride=True)["groups"]
        for name, denominator, expected in (
                ("long_views", "control", [28.8/36] + [1.2]*5),
                ("long_views", "native", [0.9]*6),
                ("short_views", "control", [1.25]*3 + [35/16, 1.25, 1.25]),
                ("short_views", "native", [20/22.4]*3 + [35/22.4, 20/22.4, 20/25.2])):
            got = groups[name]["block_ratios"]["candidate_"+denominator]
            for actual, want in zip(got, expected, strict=True):
                self.assertAlmostEqual(actual, want)

    def test_no_selector_substitution_or_lost_verification(self):
        stride = stride_data()
        for buf, mode in ((data(), True), (stride, False)):
            with self.assertRaises(ValueError):
                timing.audit(buf, stride=mode)
        lines = stride.splitlines()
        for row, token, replacement in (
                (0, b"524288", b"524287"), (2, b"4486", b"4485"),
                (3, b"4982", b"4983"), (2, STRIDE_CONTROL.encode(), timing.CONTROL.encode()),
                (3, STRIDE_CANDIDATE.encode(), timing.CANDIDATE.encode()),
                (4, STRIDE_NATIVE.encode(), STRIDE_CANDIDATE.encode()),
                (5, STRIDE_IMAGES.encode(), timing.VERIFIED.encode()),
                (-2, STRIDE_IMAGES.encode(), timing.VERIFIED.encode()),
                (6+3*7, b"case=7 ", b"case=8 "), (6+3*8, b"case=8 ", b"case=7 ")):
            with self.subTest(row=row, token=token):
                bad = lines.copy()
                self.assertIn(token, bad[row])
                bad[row] = bad[row].replace(token, replacement, 1)
                with self.assertRaises(ValueError):
                    timing.audit(b"\n".join(bad), stride=True)
        with self.assertRaises(ValueError):
            timing.audit(b"\n".join(lines[:6]+lines[7:]), stride=True)

    @unittest.skipUnless(os.getenv("PUFFIN_STRIDE_LOG"), "requires original private measure-01.log")
    def test_archived_run_matches_independent_integer_tick_sums(self):
        out = timing.audit(Path(os.environ["PUFFIN_STRIDE_LOG"]).read_bytes(), stride=True)
        self.assertEqual(out["log_sha256"], "d395f443e0c06900b69c8b1257caff972394091a4e34ac2975d8512d569928fb")
        self.assertEqual((out["hz"], out["native_bytes"], out["native_sha256"]),
                         (1_000_000_000, 5872, STRIDE_NATIVE))
        # Direct sums of the eight raw tick differences per arm and
        # block. Never convert the original absolute timestamps to floats.
        for domain, control, candidate, native in (
                ("long_views",
                 [747936, 722944, 726720, 977408, 764320, 765056],
                 [910240, 932064, 906272, 1045280, 901408, 866624],
                 [954208, 950080, 956832, 957120, 942048, 956448]),
                ("short_views",
                 [685664, 523360, 522944, 548480, 548768, 562720],
                 [904192, 652160, 656064, 625920, 625696, 625632],
                 [703328, 706880, 725504, 718496, 709376, 713184])):
            group = out["groups"][domain]
            for arm, ticks in (("control", control), ("candidate", candidate), ("native", native)):
                stats = group["us_per_draw"][arm]
                self.assertEqual(stats["n"], 48)
                self.assertAlmostEqual(stats["mean"], sum(ticks)/(1000*32*48))
                if arm != "candidate":
                    ratios = group["block_ratios"]["candidate_"+arm]
                    for ratio, num, den in zip(ratios, candidate, ticks, strict=True):
                        self.assertAlmostEqual(ratio, num/den)


if __name__ == "__main__":
    unittest.main()
