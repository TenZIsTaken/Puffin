"""Independent mathematical specification for the observed packed guide formats.

Use binary64 operations on the decoded physical inputs. Returned values are
linear and precede target conversion. This model is for diagnostics. A device
comparison must separately require bitwise equality of the entire guide set.
"""
import math
import struct


WIDTH, HEIGHT = 1712, 960
PIXELS = WIDTH * HEIGHT
R32, R16, HDR = 41, 54, 10
HIT = {R32: struct.Struct("<f"), R16: struct.Struct("<e")}
COLOR = struct.Struct("<4e")
RGBA = struct.Struct("<4B")
SAMPLE = struct.Struct("<II14f")


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def bits(number):
    return int.from_bytes(struct.pack("<f", number), "little")


def real(word):
    return struct.unpack("<f", word.to_bytes(4, "little"))[0]


def dot(left, right):
    return math.fsum(x * y for x, y in zip(left, right, strict=True))


def unit(xyz):
    norm = math.hypot(*xyz)
    require(norm > 0 and math.isfinite(norm), "invalid direction")
    return tuple(v / norm for v in xyz)


def clamp(x):
    return min(max(x, 0.), 1.)


def srgb(code):
    # IEC sRGB transfer on RGB only. The GPU performs this in its t0 SRV.
    t = code / 255
    if t <= 0.04045:
        return t / 12.92
    return ((t + 0.055) / 1.055) ** 2.4


def unpack_normal(g, b, a):
    low = g + (b % 16) * 256
    high = b // 16 + a * 16
    x, y = (2 * low - 4095) / 4095, (2 * high - 4095) / 4095
    z = 1 - abs(x) - abs(y)
    if z < 0:
        x, y = math.copysign(1 - abs(y), x), math.copysign(1 - abs(x), y)
    return unit((x, y, z))


def cosine(root, x, y, normal):
    if not root[3]:
        return real(root[2])
    ax, ay, back = (tuple(real(w) for w in root[i:i + 3]) for i in (4, 8, 12))
    horizontal = (2 * x + 1 - WIDTH) / (WIDTH * real(root[7]))
    vertical = (HEIGHT - 2 * y - 1) / (HEIGHT * real(root[11]))
    eye = unit(tuple(back[j] - ax[j] * horizontal - ay[j] * vertical for j in range(3)))
    return clamp(abs(dot(normal, eye)))


def brdf(channels, roughness, view):
    # Direct monomial sums of the EnvBRDFApprox2 fit. Keep the specular
    # squared remap, green-channel bias cap and nonnegative terms separate.
    f = tuple(1 - (1 - (code / 255) ** 2) ** 2 for code in channels)
    v, a = view, roughness ** 2
    c, d, e = v ** 3, v ** 2, roughness ** 6
    bias_top = math.fsum([0.99044, 1.29678 * a, -1.28514 * v, -0.755907 * a * v])
    bias_bottom = math.fsum([1., 20.3225 * a, 121.563 * e, 2.92338 * v, -27.0302 * a * v,
                             626.13 * v * e, 59.4188 * c, 222.592 * c * a, 316.627 * c * e])
    gain_top = math.fsum([0.0365463, 9.0632 * a, 3.32707 * v, -9.04756 * a * v])
    gain_bottom = math.fsum([1., 9.04401 * a, 5.56589 * e, 3.59685 * d, -16.3174 * a * d,
                             19.7886 * d * e, -1.36772 * c, 9.22949 * c * a, -20.2123 * c * e])
    require(bias_bottom > 0 and gain_bottom > 0, "invalid fit denominator")
    b = max(0., bias_top / bias_bottom) * clamp(f[1] * 50)
    k = max(0., gain_top / gain_bottom)
    return tuple(b + k * value for value in f)


def luminance(rgb):
    if not all(map(math.isfinite, rgb)):
        return 0.
    value = dot([max(0., x) for x in rgb], [0.2126, 0.7152, 0.0722])
    return 0.85 * clamp((value - 4) / 12)


def guides(root, x, y, base, material, reflection):
    # Gloss, G and B all participate, but none of the three alpha values
    # participates in the empty-pixel decision.
    if not any((*base[:3], *material[:3], *reflection[:3])):
        return (0.5, 0.5, 0.5, 1., 0., 0., 0., 1., 0., 0., 0., 0.)
    gloss, g, b, a = material
    n = unpack_normal(g, b, a)
    r = (255 - gloss) / 255
    reflected = brdf(reflection[:3], r, cosine(root, x, y, n))
    return (*map(srgb, base[:3]), 1., *reflected, 1., *n, r)


def evaluate(root, hit_size, hit_format, inputs, x, y):
    require(0 <= x < WIDTH and 0 <= y < HEIGHT, "out of bounds sample")
    base, material, reflection, hit, color = inputs
    i = y * WIDTH + x
    values = guides(root, x, y, *(RGBA.unpack_from(tex, i * 4) for tex in (base, material, reflection)))
    distance, mask = 0., 0.
    if root[15] & 1:
        w, h = hit_size
        # The CPU always uses the full integer mapping, including for the
        # exact-half case where a tile can share one physical read.
        at = (y * h // HEIGHT) * w + x * w // WIDTH
        decoder = HIT[hit_format]
        distance = decoder.unpack_from(hit, at * decoder.size)[0]
        require(math.isfinite(distance), "unsupported nonfinite hit")
    if root[15] & 2:
        mask = luminance(COLOR.unpack_from(color, i * COLOR.size)[:3])
    return values + (distance, mask)
