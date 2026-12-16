"""Read the private PFPSO001 original grading pipeline, without a GPU.

The CLI expects four blobs and receipt.txt in a trusted private directory.
The embedded reader uses the four fields from a larger inventory instead.
This establishes static program and state identity only. It does not grant
permission to issue commands, infer bindings or claim rendered equivalence.
"""

import argparse
import json
import math
import os
from pathlib import Path
import re
import stat
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from translation_mesh_joint import dxbc_checksum


FILES = {
    "pso_root": ("pso_root.bin", 131072),
    "pso_vs": ("pso_vs.dxil", 3697),
    "pso_ps": ("pso_ps.dxil", 16960),
    "pso_state": ("pso_state.bin", 556),
}
FIELDS = frozenset(FILES)
# The originally accepted D3D12 inputs, independently of the receipts.
VS = {
    (3697, "b28abf91dd5404cbba4d68ec64b6651fa40c9461fe24e75881e5443d28b6fec1"): "table",
    (3641, "539c479722729aef42bb37b67e0e5703ce035c42b3f7cd83c702325d09351670"): "indexed",
}
PS = (16960, "104f3b4fe5710bbbb8ded6eab537f1e48ac7ed74bc4ce79556f10a35cb11664e")


def check(value, message):
    if not value:
        raise ValueError(message)


def regular(path, directory=False):
    info = path.lstat()
    reparse = getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
    check(not reparse and (stat.S_ISDIR(info.st_mode) if directory else
                           stat.S_ISREG(info.st_mode) and info.st_nlink == 1),
          "unexpected PSO directory, file type or link")
    return info


def read(path, limit, expected=None):
    before = regular(path)
    check(0 < before.st_size <= limit and (expected is None or before.st_size == expected),
          "incorrect PSO file size")
    with path.open("rb") as file:
        check(os.path.samestat(before, os.fstat(file.fileno())), "PSO file changed on open")
        data = file.read(limit + 1)
        after = os.fstat(file.fileno())
    check(before.st_size == len(data) == after.st_size and before.st_mtime_ns == after.st_mtime_ns
          and os.path.samestat(after, regular(path)), "PSO file changed during audit")
    return data


def receipt(directory):
    data = read(directory / "receipt.txt", 1024).decode("ascii").replace("\r\n", "\n")
    lines = data.removesuffix("\n").split("\n")
    check(len(lines) == len(FILES), "expected four PSO receipts")
    fields = {}
    for key, line in zip(FILES, lines):
        name, sep, value = line.partition("=")
        check(sep and key == name, "PSO receipt order or name")
        fields[key] = value
    return fields


def dxbc(data):
    check(len(data) >= 36 and data[:4] == b"DXBC", "missing DXBC header")
    version, size, count = struct.unpack_from("<3I", data, 20)
    end = 32 + 4 * count
    check(version == 1 and size == len(data) and count in (1, 6) and end <= size,
          "unknown or truncated DXBC")
    check(data[4:20] == dxbc_checksum(data[20:]), "incorrect DXBC checksum")
    parts = {}
    # The reviewed translated VS has unaligned chunk offsets. It still
    # covers the entire container with no overlaps, holes or trailer.
    for offset in struct.unpack_from(f"<{count}I", data, 32):
        check(offset == end and offset + 8 <= size, "DXBC offset or gap")
        tag, length = struct.unpack_from("<4sI", data, offset)
        end = offset + 8 + length
        check(tag not in parts and length > 0 and end <= size, "duplicate or invalid DXBC chunk")
        parts[tag] = data[offset + 8:end]
    check(end == size, "DXBC trailer")
    return parts


def shader(data, mode):
    parts = dxbc(data)
    check(tuple(parts) == (b"SFI0", b"ISG1", b"OSG1", b"PSV0", b"HASH", b"DXIL"),
          "unreviewed shader chunk set")
    pixel = mode == "pixel"
    check(parts[b"SFI0"] == struct.pack("<Q", 0 if mode == "table" else 1 << 25),
          "descriptor indexing declaration differs")
    dx = parts[b"DXIL"]
    check(len(dx) >= 28 and len(dx) % 4 == 0 and struct.unpack_from("<II4sIII4s", dx) == (
        0x66 if pixel else 0x10066, len(dx) // 4, b"DXIL", 0x106, 16, len(dx) - 24, b"BC\xc0\xde"),
        "unexpected DXIL program/stage or truncated bitcode")
    # PSV0: resource type, space, lower, upper, kind, flags. In particular,
    # reject UAVs and the trial program's promoted descriptors.
    expected = [(2, 0, 0, 0, 13, 0)]
    if pixel:
        expected += [(1, 0, i, i, 14, 0) for i in range(3)]
        expected += [(4, 1, i, i, 11, 0) for i in (252, 253)]
    else:
        expected.append((2, 1, 128, 128, 13, 0))
        if mode == "table":
            expected.append((3, 2, 0, 0, 2, 0))
    psv = parts[b"PSV0"]
    header = 52 if pixel else 48
    base = header + 12
    check(len(psv) >= base + len(expected) * 24 and struct.unpack_from("<I", psv)[0] == header
          and struct.unpack_from("<II", psv, 4 + header) == (len(expected), 24)
          and [struct.unpack_from("<6I", psv, base + 24*i) for i in range(len(expected))] == expected,
          "unreviewed PSV0 resource contract")


def finite(bits):
    value = struct.unpack("<f", struct.pack("<I", bits))[0]
    check(math.isfinite(value), "non-finite PSO scalar")
    return value


def root(data, mode):
    parts = dxbc(data)
    check(tuple(parts) == (b"RTS0",) and mode in ("table", "indexed"), "invalid root container")
    raw = parts[b"RTS0"]
    check(len(raw) >= 24 and len(raw) % 4 == 0, "invalid RTS0 extent")
    claimed = bytearray(len(raw) // 4)

    def take(offset, n):
        i = offset // 4
        check(offset % 4 == 0 and i+n <= len(claimed) and not any(claimed[i:i+n]),
              "out-of-bounds or overlapping RTS0 records")
        claimed[i:i+n] = b"\1" * n
        return struct.unpack_from(f"<{n}I", raw, offset)

    version, count, params, ns, samplers, flags = take(0, 6)
    # IA, deny HS/DS/GS, directly indexed heaps. Mesh-capable hosts
    # additionally deny AS/MS. Visibility 1 is VS, 5 is PS.
    check(version == 2 and flags in (0xc1d, 0xf1d) and ns == 3, "root version, flags or samplers")
    # kind, visibility, register, space, constant count or flags.
    expected = [(1, 1, 0, 0, 4 if mode == "indexed" else 12), (2, 1, 128, 1, 4)]
    if mode == "table":
        expected.append((0, 1, 0, 2, 2))
    expected += [(1, 5, 0, 0, 12), (0, 5, 252, 1, 4), (3, 5, 253, 1, 2)]
    check(count == len(expected), "unexpected number of root parameters")
    entries = []
    dwords = 0
    for index, signature in enumerate(expected):
        kind, visibility, detail = take(params + 12*index, 3)
        if kind == 0:
            n, ranges = take(detail, 2)
            check(n == 1, "ambiguous SRV table")
            ty, length, reg, space, value, first = take(ranges, 6)
            check((ty, length, first) == (0, 1, 0), "unreviewed SRV range")
            extra = dict(range_type=ty, descriptors=length, offset=first, flags=value)
            dwords += 1
        else:
            reg, space, value = take(detail, 3)
            extra = dict(words=value) if kind == 1 else dict(flags=value)
            dwords += value if kind == 1 else 2
        check((kind, visibility, reg, space, value) == signature, "wrong original root binding")
        entries.append(dict(index=index, kind=("table", "constants", "cbv", "srv")[kind],
                            visibility=visibility, register=reg, space=space, **extra))

    static = []
    for i in range(ns):
        words = take(samplers + i*52, 13)
        filt, u, v, w, bias, aniso, comparison, border, low, high, reg, space, visibility = words
        # Exact accepted grading samplers. In particular s1 uses linear
        # min/mag and point mip, whereas s2 has linear mip filtering.
        check(words == ((0, 20, 21)[i], 3, 3, 3, 0, 1, 1, 0, 0, 0x41400000, i, 0, 5),
              "unreviewed static sampler")
        static.append(dict(filter=filt, address_u=u, address_v=v, address_w=w, mip_lod_bias=finite(bias),
                           max_anisotropy=aniso, comparison_func=comparison, border_color=border,
                           min_lod=finite(low), max_lod=finite(high), register=reg, space=space,
                           visibility=visibility))
    check(all(claimed) and dwords <= 64, "unaccounted root bytes or cost")
    return dict(version="1.1", flags=flags, dwords=dwords, parameters=entries, static_samplers=static)


def state(data):
    check(len(data) == 556 and data[:8] == b"PFPSO001" and data[548:] == b"POSITION",
          "wrong PSO state schema or semantic")
    w = struct.unpack_from("<135I", data, 8)

    def boolean(n):
        check(n in (0, 1), "noncanonical PSO boolean")
        return bool(n)

    targets = []
    for i in range(8):
        on, logic, src, dst, op, sa, da, oa, lo, mask = w[2+10*i:12+10*i]
        check(all((x == 0 and not on) or 1 <= x <= 11 or 14 <= x <= 21 for x in (src, dst, sa, da))
              and all((x == 0 and not on) or 1 <= x <= 5 for x in (op, oa))
              and lo < 16 and mask <= 15, "invalid blend descriptor")
        targets.append(dict(blend_enable=boolean(on), logic_op_enable=boolean(logic),
                            src_blend=src, dest_blend=dst, blend_op=op, src_blend_alpha=sa,
                            dest_blend_alpha=da, blend_op_alpha=oa, logic_op=lo, write_mask=mask))
    check(w[0] == w[2] == w[3] == 0 and w[11] == 15 and w[82] & 1, "wrong color output")
    blend = dict(alpha_to_coverage_enable=boolean(w[0]), independent_blend_enable=boolean(w[1]),
                 render_targets=targets)
    check(w[83] in (2, 3) and w[84] in (1, 2, 3) and w[92] in (0, 1, 2, 4, 8, 16)
          and w[93] in (0, 1), "invalid rasterizer")
    raster = dict(fill_mode=w[83], cull_mode=w[84], front_counter_clockwise=boolean(w[85]),
                  depth_bias=w[86] - (1 << 32 if w[86] >> 31 else 0),
                  depth_bias_clamp=finite(w[87]), depth_bias_clamp_bits=w[87],
                  slope_scaled_depth_bias=finite(w[88]), slope_scaled_depth_bias_bits=w[88],
                  depth_clip_enable=boolean(w[89]), multisample_enable=boolean(w[90]),
                  antialiased_line_enable=boolean(w[91]), forced_sample_count=w[92],
                  conservative_raster=w[93])
    check(w[94] == w[97] == 0 and w[95] <= 1 and w[96] <= 8 and max(w[98:100]) <= 255
          and max(w[100:108]) <= 8, "unreviewed depth/stencil state")

    def face(i):
        return dict(stencil_fail_op=w[i], stencil_depth_fail_op=w[i+1],
                    stencil_pass_op=w[i+2], stencil_func=w[i+3])

    depth = dict(depth_enable=boolean(w[94]), depth_write_mask=w[95], depth_func=w[96],
                 stencil_enable=boolean(w[97]), stencil_read_mask=w[98], stencil_write_mask=w[99],
                 front_face=face(100), back_face=face(104))
    colors = {0, 2, 3, 4, 6, 7, 8, *range(10, 15), 16, 17, 18, 24, 25, 26, *range(28, 33),
              *range(34, 39), 41, 42, 43, *range(49, 53), 54, *range(56, 60),
              *range(61, 66), 87, 88, 91, 93}
    check(w[108] <= 2 and w[109:112] == (3, 1, 24) and set(w[111:119]) <= colors
          and w[119] in (0, 20, 40, 45, 55), "wrong topology, RTV or DSV format")
    check(w[120:127] == (1, 0, 0, 0, 0, 0, 0), "samples, PSO flags, node or stream output")
    check(w[127:] == (1, 0, 16, 0, 0, 0, 0, 8), "unreviewed input layout")
    element = dict(semantic=data[548:].decode("ascii"), semantic_index=w[128], format=w[129],
                   input_slot=w[130], aligned_byte_offset=w[131], input_slot_class=w[132],
                   instance_data_step_rate=w[133])
    return dict(blend=blend, sample_mask=w[82], rasterizer=raster, depth_stencil=depth,
                ib_strip_cut_value=w[108], primitive_topology_type=w[109], num_render_targets=w[110],
                render_target_formats=list(w[111:119]), depth_stencil_format=w[119],
                sample_count=w[120], sample_quality=w[121], node_mask=w[122], flags=w[123],
                stream_output=dict(rasterized_stream=w[124], num_entries=w[125], num_strides=w[126]),
                input_layout=[element])


def inspect(directory: Path, fields: dict):
    """Audit the four original-PSO receipts. The caller owns dynamic evidence."""
    from blake3 import blake3
    regular(directory, directory=True)
    names = set()
    for index, path in enumerate(directory.iterdir()):
        check(index < 128, "too many archive entries")
        if path.name.casefold().startswith("pso_"):
            names.add(path.name)
    check(names == {file for file, _ in FILES.values()}, "missing or extra PSO file")
    files = {}
    data = {}
    for key, (file, limit) in FILES.items():
        value = fields.get(key)
        check(type(value) is str and re.fullmatch(r"[1-9][0-9]{0,5},[0-9a-f]{64}", value),
              "missing or malformed " + key)
        size, digest = value.split(",")
        blob = read(directory / file, limit, int(size))
        check(blake3(blob).hexdigest() == digest, "wrong " + key + " digest")
        files[key] = dict(file=file, bytes=len(blob), blake3=digest)
        data[key] = blob
    mode = VS.get((files["pso_vs"]["bytes"], files["pso_vs"]["blake3"]))
    check(mode and (files["pso_ps"]["bytes"], files["pso_ps"]["blake3"]) == PS,
          "shader pair is outside the reviewed original programs")
    shader(data["pso_vs"], mode)
    shader(data["pso_ps"], "pixel")
    signature = root(data["pso_root"], mode)
    settings = state(data["pso_state"])
    pixel = len(signature["parameters"]) - 3
    # Optional independent observations in a complete draw inventory.
    for key, expected in {
        "pixel_blake3": files["pso_ps"]["blake3"],
        "vs_program_blake3": files["pso_vs"]["blake3"],
        "vs_addressing": mode,
        "root_constants": f"Some(({pixel}, 12))",
        "root_srvs": f"[(252, {pixel+1}), (253, {pixel+2})]",
        "sample_mask": str(settings["sample_mask"]),
        "format": str(settings["render_target_formats"][0]),
    }.items():
        check(key not in fields or fields[key] == expected, "PSO audit contradicts " + key)
    return dict(files=files, vs_addressing=mode, root=signature, state=settings, replay_allowed=False,
                scope="Static accepted interface only. No dynamic binding, command or image verification.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        regular(args.directory, directory=True)
        result = inspect(args.directory, receipt(args.directory))
    except (ValueError, OSError, ImportError) as exc:
        parser.error(str(exc))
    print(json.dumps(result, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
