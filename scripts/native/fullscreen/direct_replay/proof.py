"""Verify the original receipt and derive replay expectations from the unchanged input stream."""
import hashlib
import json
from pathlib import Path
import re
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from native.fullscreen import physical
from native.fullscreen.original import check, fixture

ORIGINAL = "d28b03a74c326ed8e8c4e7ec8a234e1cb553b69da1289ba69141b7d0bcdc5dbe"
CORE = "70a6d47d335b4a15180544c01a35b84474522a369dc582d85fe057313a3aeaa0"
FIXTURES = {
    "legacy": "a37a5bf5ec2113357e214643d7cd0fe929cec96214defc2f99ad453ffbeb82b5",
    "filmic": "e97e980383baa1ec0ab7cccffab22ff6a52668aa0798d48fa07ef3b4eea39026",
}
SOURCES = {
    "pso_vs.dxil": (3641, "62b16c2b97dce8822a690e5900743ee484154da422c060e76d4b8041e0380ae7"),
    "pso_ps.dxil": (16960, "3f8f6d98b5080bb337212e0bde2cf40dd069fbb05be940c1905b0864f3c0258c"),
    "pso_root.bin": (364, "01e8331c26fd36797350c8ee609ae4ab345945c29145320d4ce37cb66ccf081a"),
    "pso_state.bin": (556, "b3beb9d75307ab25c3d7483d9b5d7b25381dfb2ceb573e18b3d39d9a2fa39ea2"),
    "native.dxil": (15744, "9f2c42f524c9eee3ae5b75c292049670e3f9171520c95c4c3ec47570006f01f8"),
    "bundle.dxil": (15984, "021e3cfb92a1ee65b73f7962cdf96b3cd9b61be1d8fd32b8124c3568aa2e803b"),
}
need = physical.check
HEAP = 1_000_000


def digest(data):
    return hashlib.sha256(data).hexdigest()


def read(path, pin, limit, size=None):
    need(isinstance(pin, str) and re.fullmatch("[a-f0-9]{64}", pin), "missing or malformed SHA256")
    n = physical.regular(path).st_size
    need(0 < n <= limit and (size is None or n == size), "incorrect file size")
    body = path.read_bytes()
    need(len(body) == n and digest(body) == pin, f"file or digest changed for {path.name}")
    return body


def parse(data):
    def pairs(fields):
        obj = dict(fields)
        need(len(obj) == len(fields), "duplicate JSON key")
        return obj
    return json.loads(data, object_pairs_hook=pairs, parse_constant=lambda _: need(False, "invalid number"))


def exact(a, b):
    # Distinguish booleans, integers and floating point in every nested field.
    return json.dumps(a, sort_keys=True, allow_nan=False) == json.dumps(b, sort_keys=True, allow_nan=False)


def pinned(archive, directory):
    for folder in (archive, directory):
        physical.regular(folder, directory=True)
    for name, (length, pin) in SOURCES.items():
        read((archive if name.startswith("pso_") else directory) / name, pin, length, length)
    return {k: v[1] for k, v in SOURCES.items()}


def wire(data, synthetic):
    """Second walk of the private reader input. Return only hashes, sizes and decisions."""
    src = memoryview(data)
    need(8 < len(src) <= 640 << 20 and src[:8] == (b"PFFIX001" if synthetic else b"PFGOR001"), "stream scope")
    pos = 8

    def fields(layout):
        nonlocal pos
        size = struct.calcsize("<"+layout)
        need(pos+size <= len(src), "truncated field")
        values = struct.unpack_from("<"+layout, src, pos)
        pos += size
        return values

    def segment(n):
        nonlocal pos
        size, = fields("I")
        need(size == n and 0 < n <= 128 << 20 and pos+n <= len(src), "invalid segment")
        pos += n
        return src[pos-n:pos]

    width, height, indexed, stride, ref, *blend = fields("9I")
    flags = 5 if synthetic else fields("I")[0]
    need(0 < width <= 4096 and 0 < height <= 2160 and indexed == 1 and flags in (1, 5)
         and 8 <= stride <= 2048 and stride % 4 == 0 and ref <= 255
         and all(w & 0x7f800000 != 0x7f800000 for w in blend), "unsupported target or strip")
    vertex, pixel, indices, table, shifts = fields("12I"), fields("12I"), fields("26I"), fields("26I"), fields("3I")
    need(len(set(indices)) == 26 and max(indices) < 1 << 20, "unsupported table overlap")
    bindings = fixture.pack.ref.resolve_slots(pixel, dict(zip(indices, table, strict=True)),
                                              dict(zip(table[3:6], shifts, strict=True)))
    need(len(bindings) == 26 and tuple(x["table_index"] for x in bindings) == indices, "lookup order")
    area = 4*width*height
    before, after = segment(area), segment(area)
    need(before != after and (not synthetic or not any(after)), "missing output transition")
    segment(24)
    segment(48)

    def descriptor():
        meta = fields("14Q")
        view = fields("10I")
        need(physical.FED < meta[0] < HEAP-1 and meta[1] and meta[2] <= 23, "unsupported slot or identity")
        return meta, view

    def texture(meta, view, vs):
        plane = physical.plane(meta[4:], view, vertex=vs)
        n = plane.row*plane.rows
        need(0 < plane.count <= 64 and meta[3] == 0, "unsupported texture")
        return tuple(segment(n) for _ in range(plane.count))

    vs, vv = descriptor()
    need(vertex[2] == vs[0] and vertex[1] == 0 and not any(vertex[4:]), "VS selector")
    vs_texel, = texture(vs, vv, True)
    cbv = {}
    constants = []
    for i in range(3):
        n = bindings[i]["padded_bytes"]
        base = bindings[i]["byte_offset"]
        need(n == (1360, 80, 64)[i] and 0 <= base <= 0x7fff0000-n and base % 16 == 0
             and bindings[i]["slot"] == physical.FED and table[i] == 0x80000000 | (base >> 4), "CBV address")
        constants.append(segment(n))
        for j, b in enumerate(constants[-1], base):
            need(cbv.setdefault(j,b) == b, "overlapping FED bytes")
    fed_bytes = max(cbv) + 1
    filmic = struct.unpack_from("<I", constants[0], 1300)[0] != 0
    tone = False
    rebased = []
    slots = {}
    for i, b in enumerate(bindings[3:]):
        meta, view = descriptor()
        slot = meta[0]
        shift = shifts[i] if i < 3 else 0
        need(slot == b["slot"] == table[i+3] and meta[3] == b["byte_offset"] == shift
             and view[1] == physical.DIMENSION[b["kind"]], "descriptor resolution")
        if view[1] == 1:
            minimum = (4, 1524, 56)[i] if i < 3 else (32 if i == 20 else 16)
            _, size = physical.buffer_span(meta[4:], view, shift, i < 3, minimum)
            part = segment(size)
            parts = (part,)
            if i < 3:
                suffix = part[shift:]
                need(len(suffix) >= minimum and len(suffix) % 4 == 0, "invalid rebase")
                rebased.append([len(suffix), digest(suffix)])
                if i == 2:
                    tone = filmic and struct.unpack_from("<i", suffix)[0] > 0
        else:
            parts = texture(meta, view, False)
        desc = (meta, view, parts)
        need(slots.setdefault(slot, desc) == desc, "inconsistent published slot")
    need(pos == len(src), "trailing stream")
    if vs[0] in slots:
        meta, view, parts = slots[vs[0]]
        need(meta[:2] == vs[:2] and meta[3:] == vs[3:] and view == vv
             and parts[0][:len(vs_texel)] == vs_texel, "ambiguous shared VS/PS slot")
    else:
        slots[vs[0]] = (vs, vv, (vs_texel,))

    table_bytes = 4*(max(indices)+1)
    common = 6*stride + 256 + sum(len(p) for _, _, parts in slots.values() for p in parts)
    shifted = sum(m[3] for m, _, _ in slots.values())
    count = len(slots)
    need(common + fed_bytes - 6*stride - 256 <= 3 << 30, "input payload cap")
    usage = [
        [count+5, common+fed_bytes+table_bytes+4*2097152, count+2, count+2],
        [count+3, common+2048-shifted, 24, 2],
        [count+3, common+2048, 24, 2],
    ]
    return dict(version=1, fixture=synthetic, width=width, height=height, flags=flags, stream_bytes=len(src),
                bytes=area, strip=[3,1,3,0], indexed_vs=True, seed_sha256=digest(before), oracle_sha256=digest(after),
                filmic=filmic, tone=tone, bias=sum(s << (8*i) for i,s in enumerate(shifts)),
                slots=count, fed_bytes=fed_bytes, table_bytes=table_bytes, logical_raw=rebased), usage


def validate_original(report, proof, mode, sha, plan):
    synthetic = mode is not None
    result = dict(vendor=4318, adapter=11269, indexed=True, fixture=synthetic, draws=2, bytes=plan["bytes"],
                  different=[0, 0])
    if synthetic:
        need(mode in FIXTURES and plan["filmic"] == (mode == "filmic"), "wrong synthetic mode")
        result.update(varying=True, changed_bytes=[197782 if plan["filmic"] else 197064]*2)
        expected = dict(scope="Synthetic original PSO repeatability only", score=False, synthetic=True,
                        mode=mode, seed=517, size=[257,193], result=result, pipeline=proof["files"],
                        executable_sha256=ORIGINAL, input_sha256=sha)
    else:
        draw = proof["draw"]
        need(draw["args"] == [3,1,3,0] and draw["topology"] == 5 and draw["kind"] == "direct"
             and draw["vertex_capacity"] >= 6 and proof["pipeline"]["vs_addressing"] == "indexed"
             and proof["original_input_check"] is True and proof["physical"]["verified"] is True
             and proof["twin"]["exact"] is True and proof["recording"]["submissions"] == 1
             and proof["missing"] == ["original_output_replay"] and proof["target_changed"] is True
             and proof["size"] == [plan["width"],plan["height"]] and proof["format"] == 24
             and proof["dynamic"]["target_flags"] == plan["flags"]
             and proof["image_sha256"]["before"] == plan["seed_sha256"]
             and proof["image_sha256"]["after"] == plan["oracle_sha256"], "unsupported physical proof")
        expected = dict(scope="one original draw replayed twice from the same seed", output_exact=True, score=False,
                        executable_sha256=ORIGINAL, input_sha256=sha, result=result, evidence=proof)
    need(exact(expected, report), "original receipt does not bind this exact draw, pipeline, executable and input")


def gate(root, programs, receipt, receipt_sha, mode):
    synthetic = mode is not None
    if synthetic:
        need(mode in FIXTURES and receipt_sha in (None, FIXTURES[mode]), "unknown synthetic pin")
        receipt_sha = FIXTURES[mode]
    original = parse(read(receipt, receipt_sha, 2 << 20))
    sources = pinned(root, programs)
    data, prior = fixture.stream(root, mode) if synthetic else check.stream(root)
    sha = digest(data)
    plan, usage = wire(data, synthetic)
    validate_original(original, prior, mode, sha, plan)
    return data, dict(scope="one sealed fullscreen draw", score=False, fixture=mode, sources=sources,
                      original_sha256=receipt_sha, original_exe_sha256=ORIGINAL, input_sha256=sha,
                      plan=plan, expected_usage=usage)
