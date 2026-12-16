"""CPU checks of the synthetic interface and finite gradient math only."""

import itertools
from pathlib import Path
import random
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import generate
import strip_case
import verify


def f(x):
    return struct.unpack("<f", struct.pack("<f", x))[0]


def madd(a, b, c):
    # A common CPU model. This is not a DXIL precision or contraction test.
    return f(a * b + c)


def sat(x):
    return min(1.0, max(0.0, f(x)))


def inputs(seed):
    raw = generate.pack.resources(bool(seed & 1), 257, 193, seed)
    cb, _, _, exp, frame, _, _, tex = [v[3] for v in itertools.islice(raw, 8)]
    return (struct.unpack("<340f", cb), struct.unpack_from("<3e", tex, 16),
            struct.unpack_from("<3e", tex, 24), struct.unpack_from("<f", exp, 4)[0],
            struct.unpack_from("<I", frame, 12 + 1520)[0] | 0xDEAD0000)


def original(data, uv):
    # Direct per-channel reference in DWORD offsets. Compute anew for
    # every pixel with no use of the vertex packet or its row mapping.
    d, t2, t3, exp, layer = data
    x, y = uv

    def channel(base, step, coeff, texel, pivot, t, t0, t1):
        result = []
        for i in range(3):
            a, b, c = [max(d[200], madd(d[coeff + j], texel[j], d[base + j * step + i])) for j in range(3)]
            mid = madd(d[pivot], madd(f(c + a), 0.5, -b), b)
            lo = madd(f(mid - a), t0, a)
            hi = madd(f(c - mid), t1, mid)
            result.append(madd(f(hi - lo), t, lo))
        return result

    vertical = channel(164, 4, 178, t2, 198, y, sat(d[167] + sat(d[177] * y)),
                       sat(sat(d[176] * sat(y - d[171])) - d[175]))
    horizontal = channel(181, 4, 195, t3, 199, x, sat(d[184] + sat(d[194] * x)),
                         sat(sat(d[193] * sat(x - d[188])) - d[192]))
    return struct.pack("<7fI", *vertical, *horizontal, exp, layer & 31)


def vertex(data):
    flat, t2, t3, exp, layer = data
    row = [flat[i:i+4] for i in range(0, len(flat), 4)]

    def stop(rgb, coeff, texel):
        return tuple(max(row[50][0], madd(coeff, texel, value)) for value in rgb)

    def midpoint(scale, low, middle, high):
        return [madd(scale, madd(f(c + a), 0.5, -b), b) for a, b, c in zip(low, middle, high, strict=True)]

    ya = stop(row[41][:3], row[44][2], t2[0])
    yb = stop(row[42][:3], row[44][3], t2[1])
    yc = stop(row[43][:3], row[45][0], t2[2])
    xa = stop(row[45][1:], row[48][3], t3[0])
    xb = stop(row[46][1:], row[49][0], t3[1])
    xc = stop(row[47][1:], row[49][1], t3[2])
    return struct.pack("<23fI", *ya, row[41][3], *midpoint(row[49][2], ya, yb, yc), row[42][3],
                       *yc, row[43][3], *xa, row[47][0], *midpoint(row[49][3], xa, xb, xc), exp, *xc, layer & 31)


def pixel(packet, constants, uv):
    low_y, mid_y, high_y, low_x, mid_x = struct.iter_unpack("<4f", packet[:80])
    high_x = struct.unpack_from("<3fI", packet, 80)
    x, y = uv
    yc = constants[44*4:45*4]
    xc = constants[48*4:49*4]
    ty0 = sat(low_y[3] + sat(yc[1] * y))
    ty1 = sat(sat(yc[0] * sat(y - mid_y[3])) - high_y[3])
    tx0 = sat(constants[46*4] + sat(xc[2] * x))
    tx1 = sat(sat(xc[1] * sat(x - low_x[3])) - xc[0])

    def ramp(a, m, c, t0, t1, t):
        def lerp(left, right, weight):
            return [madd(f(right[i] - left[i]), weight, left[i]) for i in range(3)]
        return lerp(lerp(a, m, t0), lerp(m, c, t1), t)

    v = ramp(low_y, mid_y, high_y, ty0, ty1, y)
    h = ramp(low_x, mid_x, high_x, tx0, tx1, x)
    return struct.pack("<7fI", *v, *h, mid_x[3], high_x[3])


class Hoisted(unittest.TestCase):
    def test_interpolation_and_clamps(self):
        randoms = random.Random(20261216)
        for seed in (0, 31, 517, 2**32 - 1):
            data = inputs(seed)
            for i in range(10):
                if i:
                    values = list(data[0])
                    values[164:201] = [f(randoms.uniform(-2, 2)) for _ in range(37)]
                    data = (values, *data[1:])
                vertices = [vertex(data) for _ in range(3)]
                self.assertEqual(len(vertices[0]), 96)
                self.assertEqual(len(set(vertices)), 1)
                # Nonuniform clip W and non-axis-aligned UVs. The six stops
                # may come from any vertex. Never interpolate the ramp result.
                uvs = [(0., 0.), (1., 1.), (0.5, 0.5), (-0.5, 1.25), (data[0][188], data[0][171])]
                for _ in range(8):
                    weights = [randoms.random() / w for w in (1., 0.25, 3.)]
                    uvs.append(tuple(f(sum(w * t for w, t in zip(weights, axis)) / sum(weights))
                                     for axis in ((0., 1., -0.1), (0.25, 0.1, 1.))))
                for j, uv in enumerate(uvs):
                    self.assertEqual(original(data, uv), pixel(vertices[j % 3], data[0], uv))

    def test_every_lane_can_matter(self):
        data = inputs(517)
        coords = [(i / 16, i / 16) for i in range(17)]
        expected = [original(data, uv) for uv in coords]
        for lane in range(24):
            broken = bytearray(vertex(data))
            struct.pack_into("<f", broken, lane * 4, 2.5)
            self.assertNotEqual(expected, [pixel(broken, data[0], uv) for uv in coords], lane)

    def test_source_boundaries(self):
        blocks = generate.fragments()
        self.assertIn("lutParamTex.Load(int3(4, 0, 0))", blocks["grading.hlsli"])
        self.assertIn("uint4(displayRows[2].w, displayRows[3].xyz)", blocks["grading.hlsli"])
        cpp = generate.adapter.source()
        self.assertIn("fixed ? 3 : 0", cpp)
        self.assertIn("gradient_control_rejected", cpp)
        self.assertEqual(cpp.count("D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE"), 2)
        self.assertNotIn('"FSP1"', cpp)
        self.assertNotIn('"FSR1"', cpp)

    def test_strip_stage_and_input(self):
        # Both synthetic VS entry points receive the two unmodified IA lanes.
        for source in (generate.pack.VERTEX, (generate.HERE / "vertex.hlsl").read_text(encoding="utf-8")):
            shader = strip_case.vertex(source)
            self.assertIn("main(float2 uv : POSITION)", shader)
            self.assertNotIn("SV_VertexID", shader)
            self.assertIn("float4(uv.x * 2 - 1, 1 - uv.y * 2, 0, 1)", shader)
            self.assertIn("v.tc0 = float4(uv, 1.125, 0)", shader)
            self.assertIn("v.tc1 = -0.125", shader)
        vb = list(struct.iter_unpack("<2f", strip_case.VERTICES))
        self.assertEqual(len(vb), 6)
        self.assertEqual(vb[3:], [((i << 1) & 2, i & 2) for i in range(3)])
        # Primitive zero begins at the supplied base. Its clockwise NDC
        # orientation is the same for both the offset 3 and offset 0 draws.
        for offset, area in ((3, -16), (0, -4)):
            a, b, c = [(2*u - 1, 1 - 2*v) for u, v in vb[offset:offset+3]]
            self.assertEqual((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]), area)
        for w, h in generate.pack.SIZES.values():
            # Pixel centers on the smaller triangle's diagonal are the
            # only possible ties. Integer arithmetic avoids roundoff.
            on_edge = sum((2*w*h - (2*y + 1)*w) % (2*h) == h for y in range(h))
            self.assertEqual(on_edge, (w*h) % 2)
        cpp = strip_case.source(generate.adapter.source())
        self.assertIn("D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP", cpp)
        self.assertNotIn("D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST", cpp)
        self.assertIn("DrawInstanced(3,1,3,0)", cpp)
        self.assertIn("block(\"XYAB\")", cpp)
        self.assertIn("fixed && !p.variant", cpp)
        self.assertNotIn("FSH1", cpp)

    def test_strip_receipt_mutations(self):
        item = dict(topology=5, vertex_stride=8, draw=[3, 1, 3, 0], wrong_offset_draw=[3, 1, 0, 0],
                    vertex_data_sha256=generate.ref.sha(strip_case.VERTICES), wrong_offset_pixels=24800,
                    wrong_offset_sha256="a"*64, output_sha256="b"*64)
        pixels = 257 * 193
        verify.invocation(item, pixels)
        for key, bad in (("topology", 4), ("draw", [3, 1, 0, 0]), ("draw", [3, True, 3, 0]),
                         ("vertex_stride", 16), ("vertex_data_sha256", "c"*64), ("wrong_offset_pixels", 0),
                         ("wrong_offset_draw", [3, 1, 3, 0]), ("wrong_offset_sha256", "b"*64)):
            with self.assertRaises(ValueError, msg=key):
                verify.invocation({**item, key: bad}, pixels)

    def test_strip_preserves_resource_tail(self):
        # Serialization only. These byte strings must never be executed.
        programs = {name: b"DXBC" + bytes([i])*28 for i, name in enumerate(
            ("vertex", "translated", "native", "strip_vertex", "hoisted_pixel", "hoisted_vertex"))}

        def fields(names):
            return b"".join(struct.pack("<I", 32) + programs[k] for k in names)

        header = struct.pack("<4I", 0, 257, 193, 517)
        tail = b"unchanged bindings"
        original = b"FSR1" + header + fields(("vertex", "translated", "native")) + tail
        original += bytes.fromhex(generate.ref.sha(original))
        cases = [(False, b"FSH1", ("vertex", "native"), b""),
                 (True, b"FST1", ("strip_vertex", "translated"), struct.pack("<I", 48) + strip_case.VERTICES)]
        for strip, magic, pair, extra in cases:
            expected = magic + header + fields((*pair, "hoisted_pixel", "hoisted_vertex")) + extra + tail
            packet = generate.envelope(original, programs, strip)
            self.assertEqual(packet[:-32], expected)
            self.assertEqual(packet[-32:].hex(), generate.ref.sha(expected))


if __name__ == "__main__":
    unittest.main()
