"""Unscored synthetic grading replay with the original archived VS, PS and PSO.

PFFIX001 is accepted by --fixture only. An all-zero second image reserves the
wire position of the reference. The consistency check compares two GPU draws,
with no captured pixels or independent image oracle.
"""
import argparse
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from native.fullscreen import pack, physical, pso


WIDTH, HEIGHT, SEED = 257, 193, 517
VS_SLOT = 700001
MODES = ("legacy", "filmic")


def archive(root):
    physical.regular(root, directory=True)
    physical.check({entry.name for entry in root.iterdir()} == physical.PSO_FILES | {"receipt.txt"},
                   "requires a standalone original PSO archive")
    proof = pso.inspect(root, pso.receipt(root))
    raster = proof["state"]["rasterizer"]
    physical.check(raster["fill_mode"] == 3 and raster["cull_mode"] == 1,
                   "fixture requires the solid grading PSO with culling disabled")
    return proof


def stream(root, mode):
    proof = archive(root)
    indexed = proof["vs_addressing"] == "indexed"
    physical.check(mode in MODES, "unknown fixture branch")
    bindings = pack.ref.reference(pack.ref.SHADER.read_text(encoding="utf-8"))[1]
    pixel = [0] * 8 + [8 * 32, 64 * 32, 0, 0]
    base = dict(zip(("A", "B"), pixel[8:10]))
    indices = [(base[b["table"]] + b["offset"]) // 32 for b in bindings]
    fed = (16, 1376, 1456)
    slots = [700003 + 37*i for i in range(23)]
    words = [0x80000000 | (n >> 4) for n in fed] + slots
    resolved = pack.ref.resolve_slots(pixel, dict(zip(indices, words, strict=True)),
                                      dict(zip(slots[:3], pack.SHIFTS, strict=True)))
    physical.check(len(set(indices)) == 26 and [b["table_index"] for b in resolved] == indices and
                   [b["byte_offset"] for b in resolved] == [*fed, *pack.SHIFTS, *([0]*20)] and
                   [b["slot"] for b in resolved] == [physical.FED]*3 + slots, "fixture bindings")

    # The indexed VS reads b0[b0[0].y].z. The table VS gets t0 instead.
    vertex = [0] * 12
    if indexed:
        vertex[2] = VS_SLOT
    data = bytearray(b"PFFIX001")
    data.extend(struct.pack("<5I4f", WIDTH, HEIGHT, indexed, 16, 0, 1, 1, 1, 1))
    data.extend(struct.pack("<12I12I26I26I3I", *vertex, *pixel, *indices, *words, *pack.SHIFTS))

    def segment(payload):
        data.extend(struct.pack("<I", len(payload)))
        data.extend(payload)

    def descriptor(slot, rid, shift, resource, view):
        # Synthetic publication numbers are unique within this stream.
        data.extend(struct.pack("<14Q10I", slot, slot, rid, shift, *resource, *view))

    def texture(slot, rid, dim, width, height, depth, payload, vertex_only=False):
        # RGBA16F, one mip. Array layers travel separately, volume Z stays packed.
        resource = ({2: 2, 4: 3, 5: 3, 8: 4}[dim], width, height, depth, 1, 10, 1, 0, 0, 0)
        view = (10, dim, 5768, 0, 0, 1, 0, depth if dim == 5 else 0, 0, 0)
        plane = physical.plane(resource, view, vertex=vertex_only)
        size = plane.row * plane.rows
        physical.check(len(payload) == plane.count * size, "fixture texture size")
        descriptor(slot, rid, 0, resource, view)
        for start in range(0, len(payload), size):
            segment(payload[start:start + size])

    segment(struct.pack("<I", 0xA55A5AA5) * (WIDTH * HEIGHT))
    segment(bytes(4 * WIDTH * HEIGHT))
    # Vertex slots 3..5 contain UVs. b128 maps UV to (2u-1,1-2v,0,1),
    # leaving the interpolated UV unchanged. The texel supplies tc0.z and tc1.
    segment(pack.floats(0, 0, 2, 0, 0, 2))
    segment(pack.floats(2, -2, -1, 1, 1, 1, 0, 0, 1, 1, 0, 0))
    texture(VS_SLOT, 2, 4, 1, 1, 1, struct.pack("<4e", 1.125, -.125, 0, 1), True)
    sources = pack.resources(mode == "filmic", WIDTH, HEIGHT, SEED)
    for i, (binding, (w, h, d, payload)) in enumerate(zip(resolved, sources, strict=True)):
        if i < 3:
            physical.check(len(payload) == binding["padded_bytes"], "fixture constant span")
            segment(payload)
            continue
        dim = physical.DIMENSION[binding["kind"]]
        if dim != 1:
            texture(binding["slot"], i - 2, dim, w, h, d, payload)
            continue
        raw = i < 6
        unit, typed = (4, 39) if raw else (16, 2)
        shift = binding["byte_offset"]
        resource = (1, len(payload), 1, 1, 1, 0, 1, 0, 1, 0)
        view = (typed, 1, 5768, 0, 0, 0, len(payload)//unit, 0, int(raw), 0)
        minimum = binding["required_bytes"] if raw else (32 if i == 23 else 16)
        span = physical.buffer_span(resource, view, shift, raw, minimum)
        physical.check(span == (0, len(payload)), "fixture buffer span")
        descriptor(binding["slot"], i - 2, shift, resource, view)
        segment(payload)
    return data, proof


def run(root, exe, mode):
    data, proof = stream(root, mode)
    digest = hashlib.sha256(exe.read_bytes()).hexdigest()
    proc = subprocess.run([str(exe), "--fixture", str(root)], input=data, timeout=90,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    physical.check(proc.returncode == 0 and not proc.stderr,
                   "fixture failed " + proc.stderr.decode(errors="replace")[:512])
    result = json.loads(proc.stdout)
    physical.check(proof == archive(root) and digest == hashlib.sha256(exe.read_bytes()).hexdigest(),
                   "pipeline or executable changed")
    changed = result["changed_bytes"]
    physical.check(result["fixture"] is True and result["draws"] == 2 and result["varying"] is True
                   and result["indexed"] is (proof["vs_addressing"] == "indexed")
                   and result["different"] == [0, 0] and result["bytes"] == 4 * WIDTH * HEIGHT
                   and len(changed) == 2 and 0 < changed[0] == changed[1] <= result["bytes"],
                   "missing, unchanged, flat or inconsistent synthetic output")
    return dict(scope="Synthetic original PSO repeatability only", score=False, synthetic=True,
                mode=mode, seed=SEED, size=[WIDTH, HEIGHT], result=result, pipeline=proof["files"],
                executable_sha256=digest, input_sha256=hashlib.sha256(data).hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("exe", type=Path)
    parser.add_argument("--mode", required=True, choices=MODES)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    if args.out.parent.resolve() == args.directory.resolve() or args.out.exists():
        parser.error("use a new output outside the PSO archive")
    report = run(args.directory.absolute(), args.exe.absolute(), args.mode)
    with args.out.open("x", encoding="utf-8") as out:
        json.dump(report, out, indent=2, sort_keys=True)
    print(json.dumps(report["result"]))
