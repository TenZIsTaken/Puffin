"""Check private grading inputs against one sealed GPU inventory.

This reader corroborates the serialized descriptor, binding and byte evidence.
It cannot independently recover queue state, allocation lifetimes or PSO state.
Never emit an input blob or grant permission to replay a recording.
"""

import argparse
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import fullscreen_reference as ref


VERSION = "bindings_and_payloads_v1"
PROGRAM = {
    "table": "b28abf91dd5404cbba4d68ec64b6651fa40c9461fe24e75881e5443d28b6fec1",
    "indexed": "539c479722729aef42bb37b67e0e5703ce035c42b3f7cd83c702325d09351670",
}
FED, STAGED, NULL = 606_783, 737_855, 999_999
MAX64 = 2**64 - 1
MAX32 = 2**32 - 1
N = r"(0|[1-9][0-9]{0,19})"
PSO_FILES = {"pso_root.bin", "pso_vs.dxil", "pso_ps.dxil", "pso_state.bin"}
VS_BIND = {"vs_scope", "vs_access_proven", "vs_list", "vs_position", "vs_b128_space1", "vs_texture"}
VS_FIELDS = VS_BIND | {
    "vs_program_blake3", "vs_addressing", "vs_physical_srv", "vs_physical_view",
    "vs_ia_resource", "vs_cbv_resource", "vs_cbv_path", "physical_vs",
}
# DXGI typed view -> (physical bytes in linear plane 0, typeless family).
FORMATS = {
    2: (16, 1), 6: (12, 5), 10: (8, 9), 11: (8, 9), 13: (8, 9), 16: (8, 15),
    21: (4, 19), 24: (4, 23), 26: (4, 26), 28: (4, 27), 29: (4, 27), 31: (4, 27),
    34: (4, 33), 35: (4, 33), 37: (4, 33), 41: (4, 39), 49: (2, 48), 51: (2, 48),
    54: (2, 53), 56: (2, 53), 58: (2, 53), 61: (1, 60), 63: (1, 60), 65: (1, 60),
    67: (4, 67), 87: (4, 90), 88: (4, 92), 91: (4, 90), 93: (4, 92),
}
DIMENSION = {"raw": 1, "Buffer<float4>": 1, "Texture1D<float4>": 2, "Texture2D<float4>": 4,
             "Texture2DArray<float4>": 5, "Texture3D<float4>": 8}


def check(ok, message):
    if not ok:
        raise ValueError(message)


def uint(text, limit=MAX64):
    check(re.fullmatch(N, text) and int(text) <= limit, "noncanonical or out-of-range integer")
    return int(text)


def array(fields, key, length, limit=MAX64):
    value = fields.get(key, "")
    check(value.startswith("[") and value.endswith("]"), "missing or malformed " + key)
    parts = value[1:-1].split(", ")
    check(len(parts) == length, "wrong length of " + key)
    return tuple(uint(part, limit) for part in parts)


def regular(path, directory=False):
    info = path.lstat()
    reparse = getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
    check(not reparse and (stat.S_ISDIR(info.st_mode) if directory else
                           stat.S_ISREG(info.st_mode) and info.st_nlink == 1),
          "unexpected file type, reparse point or link")
    return info


def keys(fields):
    # Reject ambiguous alternate spellings, including trailing whitespace
    # on a duplicate field and mixed-case PS/VS receipt names.
    return {k for k in fields if k.strip().lower().startswith(("physical_", "vs_"))}


def present(directory, fields):
    return (bool(keys(fields) - VS_BIND - {"vs_unavailable"})
            or any(p.name.lower().startswith(("ps_", "vs_")) for p in directory.iterdir()))


def preflight(directory):
    """Reject linked input files before hashing or following any paths."""
    regular(directory, directory=True)
    regular(directory.parent / "launcher.log")
    for i, path in enumerate(directory.iterdir()):
        # 23 descriptors, one array of <=64, 3+3 constants/VS, PSO, images and inventory.
        check(i < 101, "too many physical files")
        regular(path)


@dataclass(frozen=True)
class Plane:
    row: int
    rows: int
    first: int
    count: int
    step: int

    def padded(self):
        return ((self.row + 255) // 256) * 256 * self.rows * self.count


def plane(resource, view, *, vertex=False):
    """Selected mip, array range, volume depth and tight row width."""
    dim, width, height, layers, levels, fmt, samples, quality, layout, flags = resource
    typed, kind, mapping, reserved, mip, mips, a, b, c, d = view
    check((samples, quality, layout) == (1, 0, 0) and flags <= 7 and (not flags & 2 or flags == 2)
          and 1 <= width <= 16384 and 1 <= height <= 16384 and 1 <= layers <= 2048
          and 1 <= levels <= 15 and mip < levels
          and (mips == 1 or mips == MAX32 and mip + 1 == levels)
          and mapping == 5768 and reserved == 0, "invalid texture descriptor or mip range")
    start, count, volume = 0, 1, 1
    if (dim, kind) == (3, 5):
        start, count = a, b
        check(0 < count <= 64 and start + count <= layers and c == d == 0, "invalid array range")
    else:
        check(a == b == c == d == 0, "invalid plane, LOD clamp or tail")
        check((dim, kind) == (2, 2) and height == layers == 1
              or (dim, kind) == (3, 4) and layers == 1
              or (dim, kind) == (4, 8) and width <= 2048 and height <= 2048 and flags != 2,
              "invalid texture dimension")
        if dim == 4:
            volume = layers
    check(levels <= max(width, height, volume).bit_length(), "impossible mip count")
    check(typed in FORMATS, "unknown texture format")
    stride, family = FORMATS[typed]
    check(fmt in (typed, family) and (typed != 21 or flags == 2)
          and (flags != 2 or (fmt, typed) in {(19, 21), (39, 41), (53, 56)}),
          "incompatible view, backing format or depth plane")
    if vertex:
        check(kind == 4 and mip == 0 and flags != 2 and typed not in (21, 41, 54, 56, 58, 61, 63, 65),
              "unsupported VS texel")
        return Plane(stride, 1, 0, 1, 1)
    row = max(1, width >> mip) * stride
    rows = max(1, height >> mip) * max(1, volume >> mip)
    result = Plane(row, rows, start * levels + mip, count, levels)
    check(result.padded() <= 128 << 20, "texture copy cap exceeded")
    return result


def buffer_span(resource, view, shift, raw, minimum):
    dim, width, height, layers, levels, fmt, samples, quality, layout, flags = resource
    check((dim, height, layers, levels, fmt, samples, quality, layout) == (1, 1, 1, 1, 0, 1, 0, 1)
          and flags in (0, 4), "unexpected buffer backing")
    typed, kind, mapping, reserved, lo, hi, count, stride, tag, tail = view
    check(kind == 1 and mapping == 5768 and reserved == stride == tail == 0
          and (typed, tag) == ((39, 1) if raw else (2, 0)), "invalid buffer descriptor")
    unit = 4 if raw else 16
    offset, length = ((hi << 32) | lo) * unit, count * unit
    check(shift in ((0, 4, 8, 12) if raw else (0,)) and offset % 16 == 0
          and shift + minimum <= length <= 16 << 20 and offset + length <= width,
          "invalid physical buffer range or raw bias")
    return offset, length


def same_bytes(a, at, b, bt, size):
    with a.open("rb") as left, b.open("rb") as right:
        left.seek(at)
        right.seek(bt)
        while size:
            n = min(65536, size)
            chunk = left.read(n)
            check(len(chunk) == n and chunk == right.read(n), "overlapping physical reads disagree")
            size -= n


class Audit:
    def __init__(self, directory, fields):
        self.directory, self.f = directory, fields
        self.keys = set()
        self.files = {}
        self.slots = {}
        self.generations = {}
        self.ps_descriptors = {}
        self.buffers = {}
        self.planes = {}
        self.vs_planes = {}
        self.srvs = {}
        self.slabs = {}
        self.padded = 0

    def file(self, key, name, row, rows=1):
        self.keys.add(key)
        check(name not in self.files, "duplicate physical file")
        receipt = self.f.get(key, "").split(",")
        check(len(receipt) == 3 and receipt[:2] == [str(row), str(rows)]
              and re.fullmatch("[0-9a-f]{64}", receipt[2]), "invalid physical file receipt " + key)
        self.files[name] = (row * rows, receipt[2])
        return name

    def ps_file(self, i, j, row, rows=1):
        return self.file(f"physical_file[{i},{j}]", f"ps_{i:02}_{j:03}.bin", row, rows)

    def slab(self, key, stage, rid, width, flags, required_end, *, heap=None, shadow=True):
        """Join a live append-only placement to the exact local resource.

        Rust owns the allocation proof. Only a retained Shadow with its own
        Placed token can report this field. CUSTOM requires that evidence.
        No inference from a view's alignment, backing size or heap type.
        """
        proof = None
        if key in self.f:
            self.keys.add(key)
            proof = array(self.f, key, 6)
            owner, length, kind, page, pool, heap_flags = proof
            check(shadow and rid == owner and (stage != "ps" or rid != 0)
                  and 0 < required_end <= length <= 1 << 20
                  and width == ((length + 65535) // 65536) * 65536 and flags == 4
                  and (heap is None or heap == kind) and heap_flags == 0xc0
                  and (kind, page, pool) in ((1, 0, 0), (4, 3, 1)),
                  "invalid ownedslab resource proof " + key)
        else:
            check(heap != 4, "unproven custom heap " + key)
        check(self.slabs.setdefault((stage, rid), proof) == proof, "inconsistent ownedslab publication")

    def descriptor(self, prefix, suffix=""):
        spec_key, view_key = prefix + "srv" + suffix, prefix + "view" + suffix
        self.keys.update((spec_key, view_key))
        slot, generation, resource_id, shift, *resource = array(self.f, spec_key, 14)
        resource = tuple(resource)
        view = array(self.f, view_key, 10, MAX32)
        check(FED < slot < NULL and generation > 0, "unknown physical slot or publication")
        identity = (generation, shift, resource, view)
        check(self.slots.setdefault(slot, identity) == identity and
              self.generations.setdefault(generation, slot) == slot,
              "inconsistent physical publication")
        if "twin_bundle_first" in self.f:
            start = uint(self.f["twin_bundle_first"])
            check(not start <= slot < start + 23, "source overlaps private table")
        return slot, resource_id, shift, resource, view

    def pixel(self):
        f = self.f
        self.keys.update(("physical_gpu_shifts", "physical_ps"))
        check(f["physical_ps"] == VERSION and f.get("shift_buffer_bound") == "true",
              "invalid pixel capture version or missing shift resource")
        words = array(f, "table_words", 26, MAX32)
        indices = array(f, "table_indices", 26, MAX32)
        ud = array(f, "pixel_words", 12, MAX32)
        shifts = array(f, "physical_gpu_shifts", 3, MAX32)
        check(all(n in (0, 4, 8, 12) for n in shifts), "unverified raw shift")
        check(len(set(indices)) == len(indices) and max(indices) < (4 << 20) // 4,
              "table overlap or scratch extent")
        # Each table must at least span its largest used index.
        a, b = ud[8] // 32, ud[9] // 32
        check(a + 22 <= b or b + 43 <= a, "overlapping placed tables")
        bindings = ref.resolve_slots(ud, dict(zip(indices, words)), dict(zip(words[3:6], shifts)))
        check(tuple(x["table_index"] for x in bindings) == indices, "GPU table order")
        if "raw_shift_bytes" in f:
            check(array(f, "raw_shift_bytes", 3) == shifts, "twin and physical shifts differ")
        self.padded = 12
        # All inline words reference a single fed backing. The dword
        # encoding must round-trip without dropping high bits or clamping.
        resources = {0: None}
        end = 0
        for i, binding in enumerate(bindings[:3]):
            field = f"physical_cbv[{i}]"
            self.keys.add(field)
            rid, offset, length = array(f, field, 3)
            check(rid == 0 and length == binding["padded_bytes"] and offset == binding["byte_offset"]
                  and offset + length <= 0x7fff0000 and words[i] == (0x80000000 | (offset >> 4)),
                  "inconsistent inline physical constant")
            end = max(end, offset + length)
            self.buffers.setdefault(("ps", 0), []).append((offset, length, self.ps_file(i, 0, length), 0))
            self.padded += length
        for i, binding in enumerate(bindings[3:]):
            slot, rid, bias, resource, view = self.descriptor("physical_", f"[{i}]")
            check(slot == words[i + 3] == binding["slot"]
                  and bias == binding["byte_offset"] == (shifts[i] if i < 3 else 0)
                  and view[1] == DIMENSION[binding["kind"]], "SRV does not match shader binding")
            check(self.ps_descriptors.setdefault(slot, rid) == rid and rid <= len(resources),
                  "incorrect PS resource numbering")
            if rid == 0:
                check(resource[0] == 1 and resource[1] >= end, "fed backing shorter than constants")
            check(resources.get(rid) in (None, resource), "inconsistent physical resource")
            resources[rid] = resource
            if view[1] == 1:
                minimum = binding["required_bytes"] if i < 3 else (32 if i == 20 else 16)
                offset, length = buffer_span(resource, view, bias, i < 3, minimum)
                self.slab(f"physical_slab[{i}]", "ps", rid, resource[1], resource[9], offset + bias + minimum)
                name = self.ps_file(i + 3, 0, length)
                self.buffers.setdefault(("ps", rid), []).append((offset, length, name, 0))
                self.padded += length
            else:
                shape = plane(resource, view)
                for j in range(shape.count):
                    name = self.ps_file(i + 3, j, shape.row, shape.rows)
                    sub = (rid, shape.first + j * shape.step)
                    check(self.planes.setdefault(sub, self.files[name]) == self.files[name],
                          "inconsistent repeated texture subresource")
                    self.srvs.setdefault(slot, name)
                self.padded += shape.padded()
        check(self.padded <= 512 << 20, "physical PS capture exceeds budget")

    def vertex(self):
        f = self.f
        self.keys.update(VS_FIELDS)
        check(f["physical_vs"] == VERSION and f.get("vs_scope") == "bindings_only"
              and f.get("vs_access_proven") == "false"
              and f.get("vs_addressing") in PROGRAM
              and f.get("vs_program_blake3") == PROGRAM[f["vs_addressing"]],
              "unreviewed VS program")
        check(f.get("draw") == "[3, 1, 3, 0]" and f.get("draw_kind") == "direct"
              and f.get("topology") == "Some(5)" and f.get("title_topology") == "5"
              and f.get("expanded") == "false" and f.get("vertex_slots") == f.get("inputs") == "1",
              "unsupported vertex binding or draw")
        stamp = re.fullmatch(
            N + " part=" + N + " frame=" + N + " refresh=" + N + " indirect=" + N
            + " descriptors=" + N + " textures=" + N + " live=" + N + " root_generation=" + N,
            f.get("vs_list", ""))
        check(stamp and stamp[1] == f["list"] and max(map(uint, stamp.groups())) <= MAX64
              and uint(stamp[5]) > 0 and uint(stamp[8]) > 0 and uint(stamp[9], MAX32) > 0,
              "unverified VS recording")
        pos = re.fullmatch(
            "POSITION0 format=16 slot=0 stride=" + N + " size=" + N + " width=" + N
            + r" offsets=\[" + N + ", " + N + ", " + N + r"\] bytes=8", f.get("vs_position", ""))
        check(pos, "invalid POSITION layout")
        stride, size, width, *offsets = map(uint, pos.groups())
        ia_id, recorded_width, flags, heap = array(f, "vs_ia_resource", 4)
        base = offsets[0] - 3 * stride
        check(ia_id == 0 and recorded_width == width and flags in (0, 4) and heap in (1, 2, 4, 5)
              and 8 <= stride <= 2048 and stride % 4 == 0 and 0 <= base and base % 4 == 0
              and offsets == [base + i * stride for i in (3, 4, 5)]
              and 5 * stride + 8 <= size <= MAX32 and base + size <= width
              and (size - 8) // stride + 1 == uint(f["vertex_capacity"], MAX32),
              "inconsistent IA coverage or retained buffer")
        self.slab("vs_slab[ia]", "vs", ia_id, width, flags, offsets[-1] + 8, heap=heap)
        positions = self.file("vs_file[positions]", "vs_positions.bin", 24)
        self.buffers["vs", 0] = [(start, 8, positions, i * 8) for i, start in enumerate(offsets)]

        cb = re.fullmatch(
            "cbv param=" + N + " table=" + N + " entry=" + N + " record_size=" + N
            + r" bytes=48 aligned256=true source=(CachedAddress|Fed \{ offset: " + N + r" \})",
            f.get("vs_b128_space1", ""))
        check(cb, "invalid VS b128 binding")
        param, cb_table, cb_entry, declared = map(uint, cb.groups()[:4])
        rid, capacity, cb_flags, cb_heap, at, need = array(f, "vs_cbv_resource", 6)
        check(rid in (0, 1) and cb_flags in (0, 4) and cb_heap in (1, 2, 4, 5)
              and (rid == 1 or (capacity, cb_flags, cb_heap) == (width, flags, heap))
              and cb_table < 256 and cb_entry <= MAX32 and at % 256 == 0 and need == 48
              and need <= declared <= MAX32 and at + declared <= capacity,
              "invalid VS constant range")
        path = f.get("vs_cbv_path")
        check((path == "fed" and cb[6] and uint(cb[6]) == at)
              or (path in ("upload_block", "shadow") and cb[5] == "CachedAddress"),
              "inconsistent VS constant source")
        self.slab("vs_slab[b128]", "vs", rid, capacity, cb_flags, at + declared,
                  heap=cb_heap, shadow=path == "shadow")
        name = self.file("vs_file[b128]", "vs_b128.bin", 48)
        self.buffers.setdefault(("vs", rid), []).append((at, 48, name, 0))

        tex = re.fullmatch(
            r"Texture2D source=(Table|Word)\(" + N + r"\) b0_param=" + N + " table=" + N
            + " entry=" + N + " slot=" + N + r" path=(Staged|Single) view_mip=0 xy=0,0 channels=xy",
            f.get("vs_texture", ""))
        check(tex, "invalid VS texture binding")
        selector, data, table, entry, slot = map(uint, tex.groups()[1:6])
        address = f["vs_addressing"]
        check((table, entry) != (cb_table, cb_entry) and table < 256 and entry <= MAX32
              and (tex[7] == "Staged") == (slot >= STAGED)
              and ((address == "table" and tex[1] == "Table")
                   or (address == "indexed" and tex[1] == "Word" and selector == 2)),
              "invalid VS selector")
        params = [param, data] + ([selector] if address == "table" else [])
        if "physical_ps" in f:
            params.extend(pixel_roots(f))
        check(max(params) < 64 and len(set(params)) == len(params), "overlapping root arguments")
        bound, rid, shift, resource, view = self.descriptor("vs_physical_")
        check((slot, 2, 0) == (bound, rid, shift), "VS SRV slot, owner or bias changed")
        shape = plane(resource, view, vertex=True)
        name = self.file("vs_file[texel]", "vs_texel.bin", shape.row)
        self.vs_planes[slot] = name

    def verify_files(self, images):
        names = {"inventory.txt", *(name + ".bin" for name in images), *self.files}
        # PSO bytes and their proof are the responsibility of the separate
        # pipeline reader. Do not admit arbitrary companions or paths.
        actual = {p.name for p in self.directory.iterdir()}
        pso_keys = {Path(name).stem for name in PSO_FILES}
        if actual & PSO_FILES or pso_keys.intersection(self.f):
            check(pso_keys.issubset(self.f) and "pso_unavailable" not in self.f, "unattributed PSO files")
            names.update(PSO_FILES)
        check(actual == names, "missing or unexpected files in physical inventory")
        from blake3 import blake3
        for name, (size, digest) in self.files.items():
            path = self.directory / name
            before = regular(path)
            check(before.st_size == size, "wrong physical file size")
            with path.open("rb") as data:
                check(os.path.samestat(before, os.fstat(data.fileno())), "file changed before reading")
                check(hashlib.file_digest(data, blake3).hexdigest() == digest, "physical file digest mismatch")
            after = regular(path)
            check(os.path.samestat(before, after) and after.st_size == size
                  and after.st_mtime_ns == before.st_mtime_ns, "physical file changed while reading")
        for ranges in self.buffers.values():
            for i, (offset, length, name, bias) in enumerate(ranges):
                for start, size, other, origin in ranges[:i]:
                    lo, hi = max(start, offset), min(start + size, offset + length)
                    if hi > lo:
                        same_bytes(self.directory / name, bias + lo - offset,
                                   self.directory / other, origin + lo - start, hi - lo)
        for slot, name in self.vs_planes.items():
            if slot in self.srvs:
                same_bytes(self.directory / name, 0, self.directory / self.srvs[slot], 0, self.files[name][0])


def pixel_roots(fields):
    data = re.fullmatch(r"Some\(\(" + N + r", 12\)\)", fields.get("root_constants", ""))
    srvs = re.fullmatch(r"\[\((252|253), " + N + r"\), \((252|253), " + N + r"\)\]",
                        fields.get("root_srvs", ""))
    check(data and srvs and srvs[1] != srvs[3], "missing t252/t253 roots")
    params = [uint(data[1], 63), uint(srvs[2], 63), uint(srvs[4], 63)]
    check(len(set(params)) == 3, "duplicate PS roots")
    return params


def validate(directory, fields, report):
    """Called by inventory.inspect after receipt, table and image checks."""
    check(report.get("recording", {}).get("submissions") == 1 and report.get("capture_digests_verified")
          and fields.get("submission_receipt") == "launcher"
          and report.get("replay_allowed") is False and report.get("complete") is False,
          "physical evidence requires a single sealed submission")
    audit = Audit(directory, fields)
    ps, vs = "physical_ps" in fields, "physical_vs" in fields
    if ps:
        check("twin" in report and report["tables"]["gpu_words"] == 26,
              "physical pixel capture without corroborating control")
        pixel_roots(fields)
        audit.pixel()
    elif "physical_unavailable" in fields:
        audit.keys.add("physical_unavailable")
    else:
        check("twin_unavailable" in fields, "missing physical pixel disposition")
    if vs:
        audit.vertex()
    else:
        check("vs_payload_unavailable" in fields, "missing physical vertex disposition")
        audit.keys.add("vs_payload_unavailable")
        audit.keys.update({"vs_unavailable"} if "vs_unavailable" in fields else VS_BIND)
    check(keys(fields) == audit.keys, "unexpected, missing or conflicting physical fields")
    audit.verify_files(report["image_sha256"])
    return dict(verified=ps and vs and report["twin"]["exact"], pixel=ps, vertex=vs,
                files=len(audit.files), payload_bytes=sum(size for size, _ in audit.files.values()),
                ps_minimum_padded_bytes=audit.padded, descriptor_slots=len(audit.slots),
                scope="One recorded draw, captured input bytes and bindings only",
                replay_allowed=False, complete=False)


def inspect(directory):
    from native.fullscreen import inventory
    return inventory.inspect(directory, require_physical=True)["physical"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        print(json.dumps(inspect(args.directory), indent=2))
    except (KeyError, ValueError, OSError) as exc:
        parser.error(f"physical inventory rejected ({exc})")
