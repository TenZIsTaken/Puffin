"""Independent integer scanline oracle for the mesh grid. No shader tools required."""
from collections import Counter
from hashlib import sha256
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from translation_mesh_prefix_audit import require


def raster(triangles, side=256):
    """Add each triangle to a 2D difference array via exact scanline bounds.

    Use nonhorizontal edges in ascending y (half-open). At the pixel-center
    scanline the left edge is included and the right edge is excluded.
    """
    delta = [[0] * (side + 1) for _ in range(side)]
    for points, weight in Counter(triangles).items():
        require(all(0 <= x <= side and 0 <= y <= side for x, y in points), "bounds")
        low, middle, high = sorted(points, key=lambda p: (p[1], p[0]))
        edges = [(low, middle), (middle, high), (low, high)]
        for y in range(low[1], high[1]):
            cuts = []
            for (x0, y0), (x1, y1) in edges:
                if y0 <= y < y1:
                    # ceil(x_intersection - 1/2) for both interval ends.
                    den = 2 * (y1 - y0)
                    numerator = (x1 - x0) * (2 * (y - y0) + 1) - (y1 - y0)
                    cuts.append(x0 - (-numerator // den))
            require(len(cuts) == 2, "scanline crossings")
            delta[y][min(cuts)] += weight
            delta[y][max(cuts)] -= weight
    out = []
    for row in delta:
        value = 0
        for diff in row[:-1]:
            value += diff
            out.append(value)
        require(value + row[-1] == 0, "right edge")
    return out


def expected(counts, bias):
    require(bias in (0, 4, 8, 12), "bias")
    shift = bias // 4
    triangles = []
    for v, p in counts:
        require(1 <= v <= 128 and 1 <= p <= 128, "counts")
        points = [(16 + (20, 210, 110)[n % 3] + n // 6 - shift,
                   240 - (20, 20, 210)[n % 3] - shift) for n in range(v)]
        for n in range(p):
            first = n % max(v - 2, 1)
            triangles.append(tuple(points[(first + k) % v] for k in range(3)))
    image = raster(triangles)
    return dict(peak=max(image), covered=sum(x > 0 for x in image), visits=sum(image),
                sha256=sha256(struct.pack("<65536f", *image)).hexdigest())


def compare_cases(cases):
    require(len(cases) == 8, "case count")
    expected_arms = []
    for case in cases:
        records = case["groups"]
        counts = [row["counts"] for row in records]
        result = expected(counts, case["bias"])
        require(0 < result["covered"] < 256 * 256
                and result["peak"] == sum(row["nondegenerate"] for row in records),
                "missing geometry or overlap")
        expected_arms.append(result)
    require(expected_arms[:4] == expected_arms[4:], "typed route coverage mismatch")
    return expected_arms[:4]
