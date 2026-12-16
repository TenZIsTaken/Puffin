"""Check one geometry receipt against the pinned input pack and summarize GPU times."""
import argparse
from collections import Counter
from dataclasses import dataclass
from hashlib import sha256
from itertools import permutations
import json
from math import gcd
from pathlib import Path
import re
from statistics import median
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from scanline import raster


ADAPTER = "NVIDIA GeForce RTX 5070 Ti"
HZ = 1_000_000_000
PACK = "9a36eee03458daaf94108b4cd50de8c69be9245b533aad2fba4d3fd22cd20aea"
PIXEL = "af878b04798adeac130900774bf526d34df2706b0982fc564e552ccc14a15c3f"
MODULES = {
    "original": "a8c7ee53a30bfda6b5b0d163c225360e743418b1c46d3e22ecc921eafddf562e",
    "shared": "176c29840a7188561c76231f355597cee6d210bf811eb98175a196de4e9afd8c",
    "native32": "85f42037eb8f3e7acbfe12863478321d9ea07dbaf3a72033cd24965b15259ac3",
    "native128": "0d79a99ecc663710a819cafaec35e074264aee47351bef21ea549b7a64885a87",
    "audit32": "97911978e7bbb5a0387a69fec1e31184b2902ae9ed20ccb1fa2686020f337595",
    "audit128": "1df1ad0f6a5e8bb540d07f1ef5b00f5cfea46ae73f68dfc1d1290131dd652536",
}
ARMS = tuple(MODULES)[:4]
JOBS = {"full": (1, 1), "tile": (1, 1), "small_draws": (128, 1), "sustained": (1, 128)}
IMAGES = (
    "16efa1665a67b1d5d8677db1ce29f65d2e6cd290e72c9378b1d92b2cedc2fb84",
    "fcc59c4fd3c2cb35b165633a83657a021a588e1bc0e0285761f05742055a6b89",
    "d85da584ec675e4892590b954638a971b5edfd9872c6d01b6f5adeb718cbfcfe",
    "88444022a9a38fe0ae031759a2dcc576622ee308cf41e8389dec87a41e4171f1",
)
CLOCK = re.compile(r" start=([1-9][0-9]{0,19}) end=([1-9][0-9]{0,19}) ticks=([1-9][0-9]{0,19}) image=exact")


def require(condition, message):
    if not condition:
        raise ValueError(message)


@dataclass(frozen=True)
class Sample:
    vertices: int
    triangles: int
    active: int
    full: int
    tile: int


def decode(typed, shift, counts, views):
    """Decode packed indices and positions before running the integer scanline oracle."""
    geom, root, table = views[2], views[11], views[12]
    groups, remap = geom[shift:shift+2]
    require((groups, remap) == (4, 768), "mesh directory")
    first = shift + 3 + 4 * groups
    # The exact transform in this domain collapses to integer screen coordinates.
    world, view = table[8*shift+4:8*shift+6]
    identity = tuple(0x3f800000 if i % 5 == 0 else 0 for i in range(16))
    require(views[world][:16] == views[view][88:104] == identity, "transform")
    require(root[24:27] == (0x3f000000, 0xbf600000, 0xbf600000)
            and root[28:31] == (0, 0x3c000000, 0x3c000000), "vertex scale")
    origin, stride = (root[0] >> 7) & 0x1fffffc, (root[0] >> 3) & 60
    faces = []
    vertices = active = 0
    for g in range(groups):
        index = views[1][4*g] & 65535 if typed else g
        require(index == g, "group selector")
        h = shift + 3 + 4 * index
        count, offsets = geom[h:h+2]
        nv, nt = 1 + (count & 127), 1 + ((count >> 7) & 127)
        require((nv, nt) == counts[g], "group counts")
        vertices += nv
        points = []
        for i in range(nv):
            entry = (offsets & 65535) + i
            vertex = (geom[first + remap + entry//2] >> (16 * (entry % 2))) & 65535
            require(vertex == i, "remap")
            j = (origin + vertex * stride) // 4
            a, b = root[j:j+2]
            x, y = b >> 16, ((b & 65535) << 8) | (a & 255)
            points.append((16 + x, 240 - y))
        for i in range(nt):
            packed = geom[first + (offsets >> 16) + i]
            tri = tuple((packed >> s) & 127 for s in (0, 7, 14))
            require(max(tri) < nv, "triangle index")
            face = tuple(points[j] for j in tri)
            (x, y), (u, v), (p, q) = face
            active += (u - x) * (q - y) != (p - x) * (v - y)
            faces.append(face)
    image = raster(faces)
    require(sha256(struct.pack("<65536f", *image)).hexdigest() == IMAGES[shift], "coverage")
    tile = [image[y*256+x] for y in range(120, 136) for x in range(120, 136)]
    require(set(tile) == {active} and max(image) == active > 0, "dense tile")
    return Sample(vertices, len(faces), active, sum(image), sum(tile))


def read_pack(data):
    require(len(data) == 1286024 and data[:8] == b"MSGRID01" and sha256(data).hexdigest() == PACK,
            "unexpected pack")
    offset = 8

    def words(n):
        nonlocal offset
        value = struct.unpack_from(f"<{n}I", data, offset)
        offset += 4 * n
        return value

    samples = []
    kinds = (1, 10, *(11,) * 8, 1, 11, 11)
    sizes = (16384, 64, 2048, 512, 64, 16, 128, 128, 128, 64, 16384, 4096, 128)
    for i in range(8):
        typed, k = divmod(i, 4)
        require(words(2) == (typed, 4*k), "pack order")
        require(words(8) == (32*k, 256*k, 512*k, 1 | (typed << 28), 0, 0, k << 30, 2), "root")
        counts = [words(2) for _ in range(4)]
        views = []
        for kind, n in zip(kinds, sizes, strict=True):
            require(words(2) == (kind, n), "descriptor")
            views.append(words(n))
        samples.append(decode(typed, k, counts, views))
    require(offset == len(data) and samples[:4] == samples[4:], "typed route")
    return samples


class Receipt:
    def __init__(self, text):
        raw = text.replace("\r\n", "\n")
        require(raw.endswith("\n") and "\r" not in raw, "incomplete text")
        self.lines = raw[:-1].split("\n")
        self.i = 0

    def take(self, expected, timed=False):
        require(self.i < len(self.lines), f"missing line {self.i+1}")
        line = self.lines[self.i]
        self.i += 1
        if timed and line.startswith(expected):
            m = CLOCK.fullmatch(line[len(expected):])
            if m:
                return tuple(map(int, m.groups()))
        require(not timed and line == expected, f"line {self.i} expected {expected}")

    def done(self):
        require(self.i == len(self.lines), "extra output")


def sequence(sweep, case, job):
    start = sweep + case + tuple(JOBS).index(job)
    return tuple(ARMS[(start + shift) % 4] for shift in (0, 1, 3, 2))


def prefix(sample, case, job, slot, arm, sweep=None):
    calls, y = JOBS[job]
    visits = (sample.full if job == "full" else sample.tile) * calls * y
    phase = "verify" if sweep is None else "measure"
    row = (f"phase={phase} pass={sweep or 0} case={case} workload={job} slot={slot}"
           f" arm={arm} calls={calls} y={y} visits={visits}")
    if sweep is None:
        lanes = 32 if arm in ("native32", "audit32") else 128
        row += (f" ms={lanes*4*calls*y} primitives={sample.triangles*calls*y}"
                f" ps={visits} image=exact")
    return row


def measure(receipt, samples, detail):
    observations = []
    groups = {(case, job): [] for case in range(8) for job in JOBS}
    sums = {job: {arm: [0]*4 for arm in ARMS} for job in JOBS}
    previous = 0
    for sweep in range(4):
        for n in range(sweep, sweep + 8):
            case = n % 8
            for i in range(4):
                job = tuple(JOBS)[(case+i) % 4]
                order = sequence(sweep, case, job)
                groups[case, job].append(order)
                for slot, arm in enumerate(order):
                    row = prefix(samples[case], case, job, slot, arm, sweep)
                    start, end, ticks = receipt.take(row, timed=True)
                    require(previous <= start < end < (1 << 64) and end-start == ticks,
                            f"GPU timestamp mismatch at line {receipt.i}")
                    previous = end
                    observations.append(dict(sweep=sweep, case=case, job=job, arm=arm, slot=slot,
                                             start=start, end=end, ticks=ticks))
                    sums[job][arm][sweep] += ticks
    for orders in groups.values():
        require(len(orders) == 4 and all(set(col) == set(ARMS) for col in zip(*orders, strict=True)),
                "slot imbalance")
        pairs = Counter(pair for order in orders for pair in zip(order, order[1:]))
        require(pairs == Counter(permutations(ARMS, 2)), "unbalanced predecessors")
    ticks = [x["ticks"] for x in observations]
    result = {"minimum_ticks": min(ticks), "duration_gcd_ticks": gcd(*ticks),
              "below_one_us": sum(t * 1_000_000 < HZ for t in ticks), "workloads": {}}
    if detail:
        result["observations"] = observations
    for job, totals in sums.items():
        arms = {arm: dict(sweep_ticks=times, median_ticks=median(times),
                          median_us=median(times) * 1e6 / HZ) for arm, times in totals.items()}
        ratios = {}
        for left, right in (("shared", "original"), ("original", "native32"), ("original", "native128"),
                            ("shared", "native32"), ("shared", "native128")):
            values = [a / b for a, b in zip(totals[left], totals[right], strict=True)]
            ratios[f"{left}_over_{right}"] = {"paired": values, "median_paired": median(values)}
        calls, y = JOBS[job]
        visits = sum(s.full if job == "full" else s.tile for s in samples) * calls * y
        durations = [v["ticks"] for v in observations if v["job"] == job]
        result["workloads"][job] = dict(calls_per_arm_sweep=8*calls, groups_per_arm_sweep=32*calls*y,
                                         visits_per_arm_sweep=visits, arms=arms, duration_ratios=ratios,
                                         minimum_ticks=min(durations), maximum_ticks=max(durations),
                                         below_one_us=sum(t * 1_000_000 < HZ for t in durations))
    return result


def parse(text, samples, mode="measure", detail=False):
    require(mode in ("cpu", "device", "measure") and len(samples) == 8, "mode or samples")
    receipt = Receipt(text)
    # wcerr may flush before the buffered stdout preflight.
    adapter = f"adapter={ADAPTER}"
    early = mode != "cpu" and receipt.lines[0] == adapter
    if early:
        receipt.take(adapter)
    receipt.take(f"pack={PACK} pixel={PIXEL}")
    for arm, digest in MODULES.items():
        receipt.take(f"arm={arm} ms_sha256={digest}")
    receipt.take(f"preflight=cpu groups=32 vertices={sum(s.vertices for s in samples)}"
                 f" triangles={sum(s.triangles for s in samples)} nondegenerate={sum(s.active for s in samples)}"
                 f" full_visits={sum(s.full for s in samples)}")
    report = dict(mode=mode, score=False, scope="synthetic geometry and coverage only", pack_sha256=PACK,
                  pixel_sha256=PIXEL, mesh_sha256=MODULES)
    if mode == "cpu":
        receipt.take("pass mode=cpu")
        receipt.done()
        return report
    if not early:
        receipt.take(adapter)
    for case, s in enumerate(samples):
        for arm in ("audit32", "audit128"):
            receipt.take(prefix(s, case, "full", 0, arm))
        for job in JOBS:
            for slot, arm in enumerate(sequence(0, case, job)):
                receipt.take(prefix(s, case, job, slot, arm))
    sweeps = 4 if mode == "measure" else 0
    receipt.take(f"preflight=device exports=16 images=144 gpu_hz={HZ} passes={sweeps}")
    if sweeps:
        report.update(measure(receipt, samples, detail))
    measured = sweeps * 128
    pixels = (144 + measured) * 65536
    receipt.take(f"pass mode={mode} verified=144 measured={measured} pixels_checked={pixels}")
    receipt.done()
    report.update(adapter=ADAPTER, gpu_hz=HZ, exports=16, verified=144, measured=measured, pixels_checked=pixels)
    return report


def analyze(log_path, pack_path, mode="measure", detail=False):
    with Path(log_path).open("rb") as stream:
        raw = stream.read(256*1024 + 1)
    require(len(raw) <= 256*1024, "oversized receipt")
    with Path(pack_path).open("rb") as stream:
        samples = read_pack(stream.read(1286025))
    result = parse(raw.decode("utf-8-sig"), samples, mode, detail)
    result["log_sha256"] = sha256(raw).hexdigest()
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("pack", type=Path)
    parser.add_argument("--mode", choices=("cpu", "device", "measure"), default="measure")
    parser.add_argument("--detail", action="store_true", help="include every timed GPU observation")
    args = parser.parse_args()
    try:
        result = analyze(args.log, args.pack, args.mode, args.detail)
    except (ValueError, OSError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
