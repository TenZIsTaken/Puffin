"""Generate private, synthetic input packs for the fullscreen binding experiment."""

import argparse
import hashlib
from pathlib import Path
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import fullscreen_reference as ref


VERTEX = """
struct Vertex {
    float4 pos : SV_Position;
    float4 tc0 : TEXCOORD0;
    float tc1 : TEXCOORD1;
};

Vertex main(uint id : SV_VertexID) {
    float2 uv = float2((id << 1u) & 2u, id & 2u);
    Vertex v;
    v.pos = float4(uv.x * 2 - 1, 1 - uv.y * 2, 0, 1);
    v.tc0 = float4(uv, 1.125, 0);
    v.tc1 = -0.125;
    return v;
}
"""

KINDS = ("cbuffer", "raw", "Buffer<float4>", "Texture1D<float4>", "Texture2D<float4>",
         "Texture2DArray<float4>", "Texture3D<float4>")
SIZES = {"small": (257, 193), "full": (2560, 1440)}
SHIFTS = (4, 12, 8)


def floats(*values):
    return struct.pack(f"<{len(values)}f", *values)


def constants(filmic, width, height):
    main, jitter, display = bytearray(1360), bytearray(80), bytearray(64)
    rows = {
        0x008: (1, 1), 0x040: (.125, .875), 0x050: (.125, .25),
        0x180: (.01, .013, .008),
        0x210: (.5, .5, 1.35, 1), 0x220: (.2, .1, .08, .25),
        0x230: (1, 0, 0, 1), 0x240: (.025, 0, 2, 1.5),
        0x250: (.5, .5, 1.25, 1), 0x260: (.9, .8, .7, .3),
        0x270: (1, 0, 0, 1), 0x280: (.05, 0, 0, 2),
        0x290: (.7, .9, 1.1, .25), 0x2a0: (.8, .75, .9, .5),
        0x2b0: (.9, .9, .8, .125), 0x2c0: (2, 1.5, .1, .2),
        0x2d0: (.3, .8, .7, 1), 0x2e0: (.1, .8, 1, .9),
        0x2f0: (.5, 1, .9, .75), 0x300: (.1, 2, 2, .25),
        0x310: (.1, .125, .5, .7), 0x320: (.05,),
        0x3c0: (1, .35, .4, .2), 0x3d0: (.75,),
        0x3f0: (-3, 3, -2, 2), 0x400: (.5, .375, .75, 0),
        0x410: (1,), 0x420: (-1, 1, .125, .25), 0x434: (.01, 1.5),
        0x450: (.8, .9, .7, .7), 0x460: (.15, .25),
        0x480: (.05, .025, .95, .075), 0x490: (.9, 1, 1, .9),
        0x500: (1, .875, .025), 0x510: (0, float(filmic), 0, .925),
        0x520: (.5, 1, 33), 0x530: (.15, .85, .025, .9), 0x540: (.5, .875),
    }
    for offset, values in rows.items():
        struct.pack_into(f"<{len(values)}f", main, offset, *values)
    struct.pack_into("<2f", jitter, 64, 1 / width, 1 / height)
    struct.pack_into("<I", display, 12, int(filmic))
    struct.pack_into("<4f", display, 44, 12.92, 1 / 2.4, 1.055, .055)
    return [bytes(v) for v in (main, jitter, display)]


def resources(filmic, width, height, seed):
    for cb in constants(filmic, width, height):
        yield len(cb), 1, 1, cb
    frame = bytes(1520) + struct.pack("<I", seed & 31)
    tone = struct.pack("<4I", 1, 0, 0, 0) + floats(.3, 2, .8, 1.5, .15, .35, 1.25, .7, 1.4, .2)
    for shift, data in zip(SHIFTS, (floats(1.2), frame, tone)):
        yield shift + len(data), 1, 1, bytes([0x7f]) * shift + data

    _, bindings = ref.reference(ref.SHADER.read_text(encoding="utf-8"))
    for i, view in enumerate(bindings[6:], 6):
        name, kind = view["name"], KINDS.index(view["kind"])
        if kind == 2:
            data = floats(.625, .5, .1, .05) if name == "b0" else floats(1, .9, .875, 0, .5, .0125, .18, .01)
            yield len(data) // 16, 1, 1, data
            continue
        if kind == 3:
            w, h, d = 128, 1, 1
        elif kind == 4:
            w, h = (width, height) if name in ("sceneTex", "depthTex") else (64, 64)
            d = 1
        elif kind == 5:
            w, h, d = 64, 64, 32
        else:
            w = h = d = 33
        # RGBA16F. Small spatial tiles avoid an expensive Python loop per full-size pixel.
        def pixel(x, y, z):
            if kind == 6:
                return struct.pack("<4e", (x + .5) / w, (y + .5) / h, (z + .5) / d, 1)
            if kind == 3:
                return struct.pack("<4e", (x + .5) / w, .25, .5, 1 - x / w)
            if name == "lutParamTex" and (x, y) == (4, 0):
                return struct.pack("<4e", .5, .015625, 1, 1)
            v = (seed + i * 11 + x * 31 + y * 47 + z * 71) & 255
            return struct.pack("<4e", (v + 1) / 257, ((v ^ 173) + 1) / 257, ((v ^ 58) + 1) / 257, 1)

        data = bytearray()
        for z in range(d):
            rows = []
            for y in range(min(h, 64)):
                row = b"".join(pixel(x, y, z) for x in range(min(w, 128)))
                rows.append((row * (1 + 8 * w // len(row)))[:8 * w])
            data.extend(b"".join(rows[y % len(rows)] for y in range(h)))
        yield w, h, d, data


def create(directory, filmic, size, seed, candidate=None, variant=0, inline=False):
    if not 0 <= seed < 2**32:
        raise ValueError("seed must be a dword")
    width, height = SIZES[size]
    bindings = ref.reference(ref.SHADER.read_text(encoding="utf-8"))[1]
    if variant not in (0, 1, 2) or bool(candidate) != bool(variant) or (inline and not variant):
        raise ValueError("unsupported variant")
    pack = bytearray(struct.pack("<4s4I", b"FSP1" if variant else b"FSR1", int(filmic), width, height, seed))
    if variant:
        pack.extend(struct.pack("<II", variant, int(inline)))
    for name in ("vertex", "translated", "native"):
        path = candidate if name == "native" and candidate else directory / (name + ".dxil")
        data = path.read_bytes()
        if not 32 <= len(data) <= 65536 or data[:4] != b"DXBC":
            raise ValueError("invalid DXIL container")
        pack.extend(struct.pack("<I", len(data)))
        pack.extend(data)
    for view, (w, h, d, data) in zip(bindings, resources(filmic, width, height, seed), strict=True):
        # 32 descriptor entries separate A and B. Offsets are in guest bytes.
        index = (32 if view["table"] == "B" else 0) + view["offset"] // 32
        kind = KINDS.index(view["kind"])
        n = (1, 1, 16, 8, 8, 8, 8)[kind]
        if len(data) != w * h * d * n:
            raise ValueError("bad payload length")
        pack.extend(struct.pack("<6I", kind, index, w, h, d, len(data)))
        pack.extend(data)
    digest = hashlib.sha256(pack).digest()
    pack.extend(digest)
    prefix = ("", "cbv-", "cbv-typed-")[variant] + ("inline-" if inline else "")
    path = directory / (prefix + ("filmic" if filmic else "legacy") + ".fsr")
    with path.open("xb") as stream:
        stream.write(pack)
    print(path, "payload SHA256", digest.hex())


def vertex(directory, dxc):
    vs = directory / "vertex.hlsl"
    vs.write_text(VERTEX, encoding="utf-8", newline="\n")
    flags = ["vs_6_6" if f == "ps_6_6" else f for f in ref.FLAGS]
    subprocess.run([dxc, *flags, "-Fo", vs.with_suffix(".dxil"), vs], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="fresh output directory outside the checkout")
    parser.add_argument("--dxc", default="dxc")
    parser.add_argument("--size", choices=SIZES, default="small")
    parser.add_argument("--seed", type=int, default=517)
    args = parser.parse_args()
    ref.build(args.directory, args.dxc)
    vertex(args.directory, args.dxc)
    for filmic in (False, True):
        create(args.directory, filmic, args.size, args.seed)


if __name__ == "__main__":
    main()
