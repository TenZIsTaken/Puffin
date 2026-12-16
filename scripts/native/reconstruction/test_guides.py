"""Focused CPU-only checks of the fixed guide profile and sample specification."""
from fractions import Fraction
import hashlib
import math
import struct
import unittest

from guide_oracle import (COLOR, HDR, HEIGHT, HIT, PIXELS, R16, R32, SAMPLE, WIDTH,
                          brdf, cosine, evaluate, guides, luminance, srgb, unpack_normal)
from guide_pack import HEADER, Profile, hit_size, positions, profile, records, verify


class BinaryFormat(unittest.TestCase):
    def test_feature_combinations_and_byte_offsets(self):
        for size, mask in [("none", 0), ("853x479", 1), ("full", 5), ("half", 13)]:
            for fmt in ([R32, R16] if mask else [0]):
                for camera in (0, 1):
                    for hdr in (0, 1):
                        dims = hit_size(size)
                        case = Profile(0xFFFFFFFF, camera, dims, fmt, hdr, 4096)
                        raw = case.header()
                        self.assertEqual(profile(raw), case)
                        self.assertEqual(raw[:8], b"PRRGUID1")
                        self.assertEqual(struct.unpack_from("<8I", raw, 8),
                                         (1, case.seed, *dims, fmt, hdr * HDR, 4096, 0))
                        self.assertEqual(struct.unpack_from("<4I", raw, 40), (1712, 960, 0x3F000000, camera))
                        self.assertEqual(struct.unpack_from("<I", raw, 100)[0], mask | hdr * 2)
                        step = 4 if fmt == R32 else 2
                        self.assertEqual(struct.unpack_from("<6I", raw, 104),
                                         (4 * PIXELS,) * 3 + (math.prod(dims) * step, hdr * PIXELS * 8, 0))

    def test_fail_closed(self):
        case = Profile(517, 1, (856, 480), R16, 1, 1024)
        for i in [0, 8, 16, 20, 24, 28, 36, 40, 44, 48, 52, 56, 68, 84, 96, 100, 104, 116, 120, 124]:
            raw = bytearray(case.header())
            raw[i] ^= 1
            with self.assertRaises(ValueError, msg=f"bad header byte {i}"):
                profile(raw)
        for spec in [(-1, 1, case.hit, R16, 1, 1), (1, 0, case.hit, R16, 1, 4097),
                     (1, 0, (0, 0), R32, 0, 1), (1, 0, (1, 0), 0, 0, 1),
                     (1, 0, (1713, 960), R32, 1, 1), (1, 0, (1, 1), R16, 1, 0)]:
            with self.assertRaises(ValueError):
                Profile(*spec)
        header = case.header()
        with self.assertRaisesRegex(ValueError, "length"):
            verify(header + hashlib.sha256(header).digest())

    def test_bounded_sample_set(self):
        case = Profile(517, 1, (856, 480), R16, 1, 4096)
        locs = positions(case)
        self.assertEqual(len(set(locs)), 4096)
        self.assertTrue(all(0 <= x < WIDTH and 0 <= y < HEIGHT for x, y in locs))
        self.assertIn((WIDTH - 1, HEIGHT - 1), locs)
        self.assertEqual(len(locs), 4096)

    def test_unwritten_pixel_still_writes_optional_outputs(self):
        case = Profile(5, 0, (1, 1), R16, 1, 1)
        blank = bytes((0, 0, 0, 255))
        planes = blank, blank, blank, HIT[R16].pack(0.25), COLOR.pack(32., 32., 32., -1.)
        actual = records(case, planes)
        self.assertEqual(actual, struct.pack("<II14f", 0, 0, .5, .5, .5, 1., 0., 0., 0., 1.,
                                            0., 0., 0., 0., .25, .85))
        self.assertEqual(SAMPLE.size, 64)
        disabled = Profile(5, 0, (0, 0), 0, 0, 1)
        self.assertEqual(records(disabled, (*planes[:3], b"", b"")), actual[:-8] + bytes(8))


class Model(unittest.TestCase):
    def test_nonempty_uses_gloss_red_and_normal_alpha(self):
        case = Profile(5, 0, (0, 0), 0, 0, 1)
        zero = (0,) * 4
        a = guides(case.words, 0, 0, zero, (1, 255, 3, 0), zero)
        b = guides(case.words, 0, 0, zero, (1, 255, 3, 128), zero)
        self.assertNotEqual(a[8:11], b[8:11])
        self.assertAlmostEqual(b[11], 254 / 255)
        self.assertEqual(guides(case.words, 0, 0, zero, (255, 0, 0, 0), zero)[:3], (0.,) * 3)
        self.assertAlmostEqual(srgb(10), 10 / 255 / 12.92)
        self.assertAlmostEqual(srgb(11), 0.003346535763899161, places=15)

    def test_oct24_split_and_fold(self):
        for low in [0, 1, 1023, 2047, 2048, 4095]:
            for high in [0, 512, 2047, 2048, 3071, 4095]:
                n = unpack_normal(*(low + high * 4096).to_bytes(3, "little"))
                self.assertAlmostEqual(math.hypot(*n), 1.)
                x, y = (v / 2047.5 - 1 for v in (low, high))
                z = 1 - abs(x) - abs(y)
                t = max(0., -z)
                unfolded = x - math.copysign(t, x), y - math.copysign(t, y), z
                for a, b in zip(n, unfolded, strict=True):
                    self.assertAlmostEqual(a, b / math.hypot(*unfolded), places=14)

    def test_camera_and_brdf(self):
        case = Profile(5, 1, (0, 0), 0, 0, 1)
        ax = (0.8, 0., 0.6)
        for x, y in [(0, 0), (WIDTH - 1, 37), (684, 849)]:
            sx = ((x + .5) / WIDTH * 2 - 1) / 1.03125
            sy = (1 - (y + .5) / HEIGHT * 2) / 1.78125
            self.assertAlmostEqual(cosine(case.words, x, y, ax), abs(sx) / math.hypot(sx, sy, 1.), places=7)
        # With zero angle cosine and zero roughness both denominators reduce
        # to one. Isolate the squared F0 remap and its green bias multiplier.
        for green in [0, 1, 25, 26, 255]:
            f = (green / 255) ** 2
            f *= 2. - f
            bias = .99044 * min(1., 50 * f)
            for actual, expected in zip(brdf((0, green, 255), 0., 0.),
                                        (bias, bias + f * .0365463, bias + .0365463), strict=True):
                self.assertAlmostEqual(actual, expected, places=13)
        # At nontrivial view and roughness evaluate each row independently.
        v, a = .4, .49
        v2, v3 = v ** 2, v ** 3
        b = (.99044 - 1.28514*v + a*(1.29678 - .755907*v)) / (
            1 + 2.92338*v + 59.4188*v3 + a*(20.3225 - 27.0302*v + 222.592*v3)
            + a**3*(121.563 + 626.13*v + 316.627*v3))
        g = (.0365463 + 3.32707*v + a*(9.0632 - 9.04756*v)) / (
            1 + 3.59685*v2 - 1.36772*v3 + a*(9.04401 - 16.3174*v2 + 9.22949*v3)
            + a**3*(5.56589 + 19.7886*v2 - 20.2123*v3))
        x, y, _ = brdf((0, 255, 0), .7, v)
        self.assertAlmostEqual(x, b)
        self.assertAlmostEqual(y, b + g)

    def test_hdr_finite_and_clamp(self):
        for value in [math.nan, math.inf, -math.inf]:
            for i in range(3):
                rgb = [24.] * 3
                rgb[i] = value
                self.assertEqual(luminance(rgb), 0.)
        self.assertEqual(luminance([-1., -2., 0.]), 0.)
        self.assertAlmostEqual(luminance([4.] * 3), 0.)
        self.assertAlmostEqual(luminance([10.] * 3), .425)
        self.assertAlmostEqual(luminance([16.] * 3), .85)
        self.assertAlmostEqual(luminance([-20., 10., -1.]), .85 * (7.152 - 4) / 12)

    def test_hit_sampling_across_adjacent_rows_and_last_column(self):
        zeros = bytes(WIDTH * 4 * 3)
        for w, h in ((WIDTH, HEIGHT), (856, 480), (853, 479), (1, 1)):
            case = Profile(5, 0, (w, h), R32, 0, 1)
            hit = b"".join(HIT[R32].pack(i + .125) for i in range(w * min(h, 3)))
            for y in (0, 1, 2):
                for x in (0, 1, 2, 3, WIDTH - 1):
                    result = evaluate(case.words, case.hit, case.hit_format, (zeros, zeros, zeros, hit, b""), x, y)
                    # A binary64 divide first can land below an exact texel
                    # boundary, even at x=1 in the 1712-to-1712 mapping.
                    i = math.floor(Fraction(x, WIDTH) * w) + math.floor(Fraction(y, HEIGHT) * h) * w
                    self.assertEqual(result[-2:], (i + .125, 0.))


if __name__ == "__main__":
    unittest.main()
