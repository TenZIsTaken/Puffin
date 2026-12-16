"""Generate or verify one private synthetic guide conversion workload."""
import argparse
from dataclasses import dataclass
import hashlib
import math
from pathlib import Path
import re
import struct

from guide_oracle import (COLOR, HDR, HEIGHT, HIT, PIXELS, R16, R32, SAMPLE, WIDTH,
                          bits, dot, evaluate, real, require)

MAGIC = b"PRRGUID1"
VERSION = 1
HEADER = struct.Struct("<8s8I16I5II")
MAX_SIZE = HEADER.size + PIXELS * 24 + 4096 * SAMPLE.size + 32
assert HEADER.size == 128 and SAMPLE.size == 64


@dataclass(frozen=True)
class Profile:
    seed: int
    camera: int
    hit: tuple
    hit_format: int
    hdr: int
    samples: int

    def __post_init__(self):
        require(0 <= self.seed < 1 << 32 and 1 <= self.samples <= 4096, "invalid seed or sample count")
        require(self.camera in (0, 1) and self.hdr in (0, 1), "unknown feature")
        w, h = self.hit
        if self.hit_format:
            require(self.hit_format in HIT and 1 <= w <= WIDTH and 1 <= h <= HEIGHT, "unsupported hit input")
        else:
            require(w == h == 0, "absent hit must have zero size")

    @property
    def flags(self):
        mode = {(0, 0): 0, (WIDTH, HEIGHT): 5, (WIDTH // 2, HEIGHT // 2): 13}
        return mode.get(self.hit, 1) | (2 * self.hdr)

    @property
    def lengths(self):
        step = HIT[self.hit_format].size if self.hit_format else 0
        return (4 * PIXELS,) * 3 + (self.hit[0] * self.hit[1] * step, self.hdr * PIXELS * COLOR.size)

    @property
    def words(self):
        # An orthonormal, rotated camera with separate positive projection
        # scales. Synthetic values, independent of all title constants.
        axes = (0.8, 0., 0.6, 1.03125, -0.36, 0.8, 0.48, 1.78125, -0.48, -0.6, 0.64)
        camera = tuple(map(bits, axes)) if self.camera else (0,) * 11
        return (WIDTH, HEIGHT, bits(.5), self.camera, *camera, self.flags)

    def header(self):
        return HEADER.pack(MAGIC, VERSION, self.seed, *self.hit, self.hit_format,
                           self.hdr * HDR, self.samples, 0, *self.words, *self.lengths, 0)


def profile(header):
    require(len(header) == HEADER.size, "truncated header")
    fields = HEADER.unpack(header)
    magic, version, seed, w, h, fmt, hdr, count, reserved = fields[:9]
    require((magic, version, reserved, fields[-1]) == (MAGIC, VERSION, 0, 0), "version or reserved word")
    require(hdr in (0, HDR), "unknown HDR texture")
    root = fields[9:25]
    result = Profile(seed, root[3], (w, h), fmt, int(bool(hdr)), count)
    require(result.header() == header, "unexpected root values, sizes or flags")
    if result.camera:
        rows = [list(map(real, root[i:i + 3])) for i in (4, 8, 12)]
        require(all(abs(dot(a, b) - int(i == j)) < 1e-4
                    for i, a in enumerate(rows) for j, b in enumerate(rows)), "nonorthonormal camera")
        require(real(root[7]) > 0 and real(root[11]) > 0, "invalid scales")
    return result


def hit_size(text):
    if text == "none":
        return (0, 0)
    if text == "half":
        return (WIDTH // 2, HEIGHT // 2)
    if text == "full":
        return (WIDTH, HEIGHT)
    match = re.fullmatch(r"([1-9]\d{0,3})x([1-9]\d{0,3})", text)
    if not match:
        raise argparse.ArgumentTypeError("expected none, half, full or WxH")
    return tuple(map(int, match.groups()))


def positions(case):
    # Include both ends of each axis, tile boundaries and asymmetric centers.
    fixed = [(0, 0), (WIDTH - 1, HEIGHT - 1), (1, 0), (0, 1), (1, 1),
             (WIDTH - 1, 0), (0, HEIGHT - 1), (7, 7), (8, 8), (15, 15),
             (16, 16), (WIDTH // 2, HEIGHT // 2), (WIDTH // 2 - 1, HEIGHT // 2 - 1),
             (1023, 719), (1024, 720), (WIDTH - 2, HEIGHT - 1)]
    selected = fixed[:case.samples]
    seen = set(selected)
    step = 65537
    require(math.gcd(step, PIXELS) == 1, "sample step")
    state = case.seed % PIXELS
    while len(selected) < case.samples:
        state = (state + step) % PIXELS
        at = (state % WIDTH, state // WIDTH)
        if at not in seen:
            selected.append(at)
            seen.add(at)
    return selected


def random_plane(case, slot):
    # Domain-separated deterministic bytes for every texel, including unused alpha.
    key = MAGIC + struct.pack("<II", case.seed, slot)
    return bytearray(hashlib.shake_256(key).digest(case.lengths[slot]))


def generate(case):
    base, normal, f0, hit, hdr = (random_plane(case, slot) for slot in range(5))
    if hit:
        step = HIT[case.hit_format].size
        # Positive finite distances. R32 carries non-half-aligned mantissas.
        start, span = (0x30, 0x28) if step == 2 else (0x3d, 6)
        hit[step - 1::step] = hit[step - 1::step].translate(bytes(start + i % span for i in range(256)))
        for i, value in enumerate((0., -0., 2. ** -24, 0.5, 1., 1.00048828125, 65504.)):
            if i * step < len(hit):
                HIT[case.hit_format].pack_into(hit, i * step, value)
    if hdr:
        # Mixed sign, finite half values. Add explicit nonfinite probes below.
        mapping = bytes((i & 128) | (0x30 + i % 36) for i in range(256))
        hdr[1::2] = hdr[1::2].translate(mapping)
    anchors = positions(case)
    corners = [(0, 0), (4095, 4095), (4095, 0), (0, 4095), (2047, 2048),
               (2048, 2047), (2047, 2047), (2048, 2048), (1, 4094), (1024, 3072)]
    colors = [(32., 32., 32., 1.), (4., 4., 4., 1.), (16., 16., 16., 1.),
              (8., 8., 8., 1.), (-2., -1., -0.5, 1.), (32., -8., 1., 1.),
              (math.nan, 32., 32., 1.), (32., math.inf, 32., 1.), (32., 32., -math.inf, 1.),
              (12., 12., 12., math.nan), (65504., 0., 0., 0.), (0., 0., 0., 0.)]
    for i, (x, y) in enumerate(anchors[:16]):
        at = y * WIDTH + x
        j = at * 4
        if i <= 1:
            # All three RGB triplets zero. Changing just the three alpha
            # channels must not turn an unwritten pixel into valid geometry.
            base[j:j + 4] = normal[j:j + 4] = f0[j:j + 4] = bytes((0, 0, 0, 255 * i))
        else:
            u, v = corners[(i - 2) % len(corners)]
            gloss = (255, 0, 1, 254, 127, 128)[(i - 2) % 6]
            normal[j:j + 4] = bytes((gloss, u % 256, (u >> 8) | ((v & 15) << 4), v >> 4))
            base[j:j + 4] = bytes((10, 11, 255, 0))
            f0[j:j + 4] = bytes((255, (0, 25, 26, 255)[i % 4], 1, 0))
        if hdr:
            COLOR.pack_into(hdr, at * COLOR.size, *colors[i % len(colors)])
    return base, normal, f0, hit, hdr



def records(case, inputs):
    root = case.words
    return b"".join(SAMPLE.pack(x, y, *evaluate(root, case.hit, case.hit_format, inputs, x, y))
                    for x, y in positions(case))


def make(case):
    header = case.header()
    require(profile(header) == case, "profile mismatch")
    inputs = generate(case)
    require(tuple(map(len, inputs)) == case.lengths, "input size mismatch")
    data = bytearray(header)
    for tex in inputs:
        data.extend(tex)
    data.extend(records(case, inputs))
    data.extend(hashlib.sha256(data).digest())
    return data


def verify(data):
    case = profile(data[:HEADER.size])
    end = HEADER.size + sum(case.lengths)
    require(len(data) == end + SAMPLE.size * case.samples + 32, "wrong pack length")
    view = memoryview(data)
    require(hashlib.sha256(view[:-32]).digest() == view[-32:], "wrong pack hash")
    start = HEADER.size
    inputs = []
    for size, expected in zip(case.lengths, generate(case), strict=True):
        plane = view[start:start + size]
        require(plane == expected, "seed or texture mismatch")
        inputs.append(plane)
        start += size
    require(records(case, inputs) == view[end:-32], "sample mismatch")
    return case


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("path", type=Path)
    ap.add_argument("--seed", type=int, default=517)
    ap.add_argument("--camera", type=int, choices=(0, 1), default=1)
    ap.add_argument("--hit", type=hit_size, default="half")
    ap.add_argument("--hit-format", type=int, choices=(R16, R32), default=R16)
    ap.add_argument("--hdr", type=int, choices=(0, 1), default=1)
    ap.add_argument("--samples", type=int, default=1024)
    ap.add_argument("--verify", action="store_true", help="regenerate and compare the pack selected by its header")
    args = ap.parse_args()
    try:
        if args.verify:
            with args.path.open("rb") as f:
                data = f.read(MAX_SIZE + 1)
            case = verify(data)
        else:
            case = Profile(args.seed, args.camera, args.hit, 0 if args.hit == (0, 0) else args.hit_format,
                           args.hdr, args.samples)
            data = make(case)
            with args.path.open("xb") as f:
                f.write(data)
    except (OSError, ValueError) as error:
        ap.error(str(error))
    print(f"{args.path} bytes={len(data)} flags={case.flags} camera={case.camera} samples={case.samples}")
    print(f"payload_sha256={data[-32:].hex()}")
    print(f"file_sha256={hashlib.sha256(data).hexdigest()}")


if __name__ == "__main__":
    main()
