"""Predict ordered b7a8 additive-alpha and half-weight RGB from the original MS."""

import argparse
from hashlib import sha256
from pathlib import Path
import shutil
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import grouped
import pack
import scanline
import translation_mesh_exports as model
from translation_mesh_prefix_audit import require


# The all-typed, 32-hit case remains in the separate additive trial.
SELECTED = (0, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11)
REVERSED = ((3, 4), (5, 8), (6, 7))
RGBA = struct.Struct("<4f")


def exports(state):
    def attribute(vertex, semantic, n):
        return tuple(model.fp(state.exports[171, vertex, semantic, 0, j][-2]) for j in range(n))

    stream = []
    vertices, primitives = state.exports[168, 0]
    for prim in range(primitives):
        _, a, b, c = state.exports[169, prim]
        vertices_xy = [attribute(vertex, 0, 4) for vertex in (a, b, c)]
        points = tuple((int(128*(x+1)), int(128*(1-y))) for x, y, z, w in vertices_xy)
        if vertices < 3:
            require(len(set(points)) < 3, "nondegenerate control")
            continue
        require(sorted(points) == [(36, 220), (126, 30), (226, 220)], "different coverage")
        color, uv, t9, normal, tangent, clip, t10 = (
            attribute(a, i, n) for i, n in enumerate((4, 2, 1, 3, 4, 3, 4), 1))
        require(a in (0, 1) and clip == vertices_xy[0][:3]
                and clip == ((-0.71875, 0.765625)[a], -0.71875, 0.5), "provoking vertex")
        require(color == (.25, .5, .75, 1.) and uv == (0., 0.) and t9 == (1.,)
                and t10 == (0., 0., .5, 1.) and tangent[1] == 0. and tangent[3] == 1.
                and tangent[0] < -.6 and tangent[2] < -.6, "material outputs")
        require(all(abs(x) < .99 for x in normal) and abs(normal[2]) > .25
                and abs(normal[1] + .5) > .4 and (normal[2] > 0.) == bool(a)
                and (normal[1] < -.5) == bool(a), "normal thresholds")
        stream.append((points, tuple((
            color[2] if clip[0] > 0 else color[0],
            color[1] if (normal[2] > 0) != bool(mode & 1) else uv[0],
            color[3] if (normal[1] < -.5) != bool(mode & 2) else t10[2],
            tangent[3]*t9[0]) for mode in range(4))))
    return stream


def image(stream):
    # Blend in primitive order. Assert each intermediate is exactly
    # representable, independently of the C++ integer bit-string oracle.
    require(0 < len(stream) <= 22, "RGB precision bound")
    palette = []
    for mode in range(4):
        dest = (0.,)*4
        for _, colors in stream:
            dest = tuple(s + d*(.5 if i < 3 else 1.)
                         for i, (s, d) in enumerate(zip(colors[mode], dest)))
            require(RGBA.unpack(RGBA.pack(*dest)) == dest, "blend rounding")
        palette.append(RGBA.pack(*dest))
    counts = scanline.raster([points for points, _ in stream])
    require(set(counts) == {0, len(stream)} and counts.count(len(stream)) == 18055,
            "nonuniform overdraw")
    data = bytearray(256*256*16)
    for i, hits in enumerate(counts):
        if hits:
            y, x = divmod(i, 256)
            pattern = ((x ^ y) & 1) | ((((x >> 2) ^ (y >> 3)) & 1) << 1)
            data[16*i:16*i+16] = palette[pattern]
    return sha256(data).hexdigest(), palette


def audit(program):
    counts = grouped.COUNTS[0]
    resource_sets = [model.pack(counts, typed, 0) for typed in (False, True)]
    direct, typed = resource_sets
    redirected = list(typed.resources[1].data)
    redirected[:16:4] = [3]*4
    for data in (direct, typed):
        resource_sets.append(model.Pack({**data.resources, 1: model.Resource(10, tuple(redirected))},
                                        (counts[3],)*4 if data.typed else counts, data.typed, 0))
    planes = []
    for data in resource_sets:
        plane = []
        for x in range(4):
            state = program.run(data, x)
            model.geometry(state, data)
            plane.extend(exports(state))
        planes.append(plane)
    require(planes[0] == planes[1] == planes[2] and len(planes[0]) == 3 and len(planes[3]) == 8,
            "control streams")
    colors = {}
    hashes = []
    for index in SELECTED:
        rows, mask, remap = grouped.TESTS[index]
        sequence = [planes[2*int(remap) + ((mask >> i) & 1)] for i in range(rows)]
        stream = [tri for row in sequence for tri in row]
        digest, palette = image(stream)
        colors[index] = sequence, palette
        hashes.append(digest)
        print(f"ordered={index} rows={rows} hits={len(stream)} image={digest}")
    for i, j in REVERSED:
        first, a = colors[i]
        second, b = colors[j]
        require(first == second[::-1] and all(x[12:] == y[12:] and x[:4] != y[:4] and
                x[4:8] != y[4:8] and x[8:12] != y[8:12] for x, y in zip(a, b)),
                "reversing rows must change every shaded RGB value but preserve alpha")
    print("ordered_sha256=" + sha256("".join(hashes).encode("ascii")).hexdigest())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inputs", type=Path)
    parser.add_argument("control", type=Path)
    parser.add_argument("--dxc", type=Path, default=shutil.which("dxc"))
    args = parser.parse_args()
    require(args.inputs.stat().st_size == 1286024 and args.control.stat().st_size == 12736, "size")
    archive = args.inputs.read_bytes()
    require(sha256(archive).hexdigest() == pack.SHA and archive == grouped.source_bytes(), "inputs")
    require(sha256(args.control.read_bytes()).hexdigest() == model.APPROVED[0], "control")
    require(args.dxc and Path(args.dxc).is_file(), "supply SDK dxc")
    text = subprocess.run([str(args.dxc), "-dumpbin", str(args.control)], capture_output=True,
                          text=True, timeout=20, check=True).stdout
    pack.address_check(text)
    program = model.Program(text, 0)
    grouped.prove(program, 0, grouped.COUNTS[0])
    audit(program)


if __name__ == "__main__":
    main()
