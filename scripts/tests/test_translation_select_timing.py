from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import translation_select_timing as timing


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


if __name__ == "__main__":
    unittest.main()
