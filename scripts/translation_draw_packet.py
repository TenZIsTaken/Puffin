"""Independent final-bitcode proof for archived_relocate_pixel.

Run with the private dump directory, with its successful SDK test log
alongside it as <directory>.log. NVIDIA USER_ZERO variant only. Requires
Puffin's exact unabbreviated bitcode subset and trusted inputs. The geometry
binary is already matched to its ordinary translation by the Rust producer.
Check its actual b0 reads against the original width and populated words.
For each emitted PS pair prove the ordered residual operations identical
after accounting for b0 row displacement, annotation and array extent.
The host must write both images exactly, including both zero words. No
device execution, shader identity authentication or timing is performed.
"""
import argparse
from collections import defaultdict
from dataclasses import dataclass, replace
from hashlib import sha256
import json
from pathlib import Path
import re
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import require
import translation_mesh_projection as projection
from translation_mesh_projection import literal


@dataclass(frozen=True)
class Layout:
    mask: int
    zero: int

    def __post_init__(self):
        require(0 <= self.zero < 64 and 0 < self.mask < 1 << 64
                and self.mask & (1 << self.zero), "invalid zero or populated word mask")

    @property
    def width(self):
        return projection.padded(self.mask.bit_length())


def receipt(log):
    pair = r"([0-9a-f]{16}\+[0-9a-f]{16})"
    segments = defaultdict(dict)
    accepted, declined = {}, set()
    require("test result: ok. 1 passed; 0 failed;" in log, "missing successful SDK test")
    for line in log.splitlines():
        if line.startswith("segment "):
            m = re.fullmatch(r"segment " + pair + r" (ms|vs|ps) mask=([0-9a-f]{16}) zero=(\d+)", line)
            require(m and m[2] not in segments[m[1]], "bad segment or duplicate")
            segments[m[1]][m[2]] = Layout(int(m[3], 16), int(m[4]))
        elif line.startswith(("relocated ", "declined ")):
            m = re.fullmatch(r"(?:relocated|declined) " + pair + r" offset=(\d+) width=(\d+)", line)
            require(m and m[1] not in accepted and m[1] not in declined, "bad pair line")
            if line.startswith("declined "):
                declined.add(m[1])
            else:
                accepted[m[1]] = (int(m[2]), int(m[3]))
    summary = re.findall(r"^pixel relocation checked=(\d+) accepted=(\d+)(?: linked=(\d+))?\r?$",
                         log, re.MULTILINE)
    require(accepted and accepted.keys() == segments.keys()
            and len(summary) == 1 and log.count("pixel relocation checked=") == 1
            and summary[0][:2] == (str(len(accepted)+len(declined)), str(len(accepted)))
            and int(summary[0][2] or 0) <= len(declined) + sum("ms" in row for row in segments.values()),
            "missing or ambiguous selections")
    for key, (offset, size) in accepted.items():
        stages = segments[key]
        require(set(stages) in ({"ms", "ps"}, {"vs", "ps"}), "incomplete pair")
        geometry = "ms" if "ms" in stages else "vs"
        require((offset, size) == (stages[geometry].width, stages["ps"].width)
                and offset + size <= 64, "wrong geometry or PS size")
    return segments, len(declined)


def vertex(blob):
    # The shared signature checker is specific to mesh/pixel. Validate the
    # VS program envelope, resolve direct input IDs and parse its full body.
    require(blob[:4] == b"DXBC" and struct.unpack_from("<3I", blob, 20) == (1, len(blob), 6),
            "expected VS container")
    pos = 56
    for i, tag in enumerate((b"SFI0", b"ISG1", b"OSG1", b"PSV0", b"HASH", b"DXIL")):
        require(dx.u32(blob, 32 + i*4) == pos and blob[pos:pos+4] == tag, "invalid VS part")
        length = dx.u32(blob, pos+4)
        body = blob[pos+8:pos+8+length]
        require(len(body) == length, "short VS part")
        pos += 8 + length
    require(pos == len(blob) and len(body) % 4 == 0 and struct.unpack_from("<II4sIII", body)
            == (0x10066, len(body)//4, b"DXIL", 0x106, 16, len(body)-24), "invalid VS envelope")
    rec = dx.records(body[24:])
    types, values, decl = dx.declarations(rec)
    (ins, outs, prims), view, _, md = dx.metadata(rec, values)
    require(not prims, "unexpected VS primitive outputs")
    rows = []
    for j, (idx, name, comp, kind, indices, _, count, width, row, col, mask) in enumerate(ins or ()):
        require(dx.integer(idx) == j and len(indices) == 1 and dx.integer(count) == 1
                and 1 <= dx.integer(width) <= 4 and (not mask or dx.integer(mask[0]) == 3),
                "unexpected VS input")
        rows.append(dx.Element(name, dx.integer(indices[0]), dx.integer(row), dx.integer(col),
                               dx.integer(width), dx.integer(kind), dx.integer(comp), 0,
                               dx.integer(mask[1]) if mask else 0))
    ops, accesses = dx.instructions(rec, types, values, rows, False)
    return dx.Stage(rows, ops, accesses, view, (None, None, md, decl, rec[17], outs))


def prefix_decl(stage, width):
    # The immutable prefix may reuse an existing i32 array type (e.g. a
    # matching LDS declaration). Follow its actual reference. Never widen it.
    (_, _, (md, _), _, records, _) = stage.abi
    name, ptr, label, space, reg, count, size, extra = md["dx.resources"][2][0]
    require((literal(name), ptr[0], ptr[2], label, literal(space), literal(reg),
             literal(count), literal(size), extra) == (0, 3, (), "", 0, 0, 1, width*4, None),
            "prefix b0 declaration")
    types = [t for t in records if t[0] not in (1, 19)]
    p = ptr[1]
    require(types[p] == (8, (p-1, 0)), "prefix b0 pointer")
    tag, (packed, arr) = types[p-1]
    require((tag, packed) == (20, 0) and types[arr] == (11, (width, size[1]))
            and types[size[1]] == (7, (32,)), "prefix b0 array type")


def trace(ops, layout, offset):
    """Validate every b0 consumer. Ignore only exclusive address helpers."""
    require(0 <= offset <= 64 - layout.width and offset % 4 == 0, "invalid displacement")
    defs = {op.result: op for op in ops if op.result is not None}
    users = defaultdict(list)
    for op in ops:
        for x in op.args:
            if isinstance(x, int):
                users[x].append(op)
    h = projection.annotated(defs, (0, 0, 0, 2), (13, 4*(offset+layout.width)))
    raw = defs[h].args[1]
    require(users[raw] == [defs[h]], "b0 handle escaped")
    mark = {}
    remove = set()
    zero = None
    read_mask = 0
    for load in users[h]:
        require(load.name == "dx.op.cbufferLoadLegacy.i32" and load.result is not None
                and load.block == 0 and len(load.args) == 3 and load.args[1] == h
                and literal(load.args[0]) == 59 and users[load.result], "invalid b0 use")
        at = load.args[2]
        row = literal(at)
        fixed = row is not None
        if not fixed:
            require(zero is not None, "missing direct zero")
            if at == zero:
                row = 0
            else:
                add = defs[at]
                require(add.name == "binary" and add.traits == (0,) and add.block == 0
                        and len(add.args) == 2 and add.args[1] == zero and users[at] == [load],
                        "unknown dynamic row or shared add")
                row = literal(add.args[0])
                remove.add(at)
        require(row is not None and offset <= row*4 <= offset+layout.width-4,
                "b0 access outside assigned segment")
        local = row*4-offset
        for ex in users[load.result]:
            require(ex.name == "extract" and ex.args == (load.result,) and ex.result is not None
                    and ex.traits in ((0,), (1,), (2,), (3,)), "unexpected b0 tuple use")
            pos = local + ex.traits[0]
            require(layout.mask & (1 << pos), "padding consumed")
            if fixed:
                require(zero is None and pos == layout.zero and ex.block == 0, "bad fixed zero")
                zero = ex.result
            else:
                require(pos != layout.zero, "unexpected zero source")
            read_mask |= 1 << pos
        mark[load.result] = ("fixed" if fixed else "dynamic", local)
    require(zero is not None and mark, "unobserved b0")
    body = []
    for op in ops:
        if op.result in remove:
            continue
        if op.result == h:
            code, source, (agg, ty, (kind, size)) = op.args
            props = (agg, ty, (kind, (*size[:2], "size")))
            op = replace(op, args=(code, source, props))
        elif op.result in mark:
            tag = mark[op.result]
            # Keep the exact SSA zero producer as an operand of every
            # normalized dynamic read for comparison across both programs.
            args = (*op.args[:2], tag) + ((zero,) if tag[0] == "dynamic" else ())
            op = replace(op, args=args)
        body.append(op)
    return list(projection.normalized(body)), {
        "row_reads": len(mark), "words_used": read_mask.bit_count(), "row_adds": len(remove)
    }


def check_pixel(a, b, ps, offset):
    require(a.rows == b.rows and a.accesses == b.accesses and a.deps == b.deps
            and projection.width_abi(a, ps.width) == projection.width_abi(b, ps.width+offset),
            "unexpected pixel ABI change")
    first, left = trace(a.ops, ps, 0)
    second, right = trace(b.ops, ps, offset)
    require(first == second, "unmodeled pixel residual operation or control flow")
    return {"before": dict(**left, **projection.pressure(a.ops)),
            "after": dict(**right, **projection.pressure(b.ops))}


def audit(folder, logfile=None):
    log = (logfile or folder.with_name(folder.name+".log")).read_bytes()
    segments, declined = receipt(log.decode("utf-8"))
    files = set()
    pairs = []
    for key, slots in segments.items():
        tag = "ms" if "ms" in slots else "vs"
        offset = slots[tag].width
        stem = key.replace("+", ".") + f".{offset}"
        hashes = {}

        def read(label):
            path = folder / f"{stem}.{label}.dxil"
            files.add(path.name)
            require(0 < path.stat().st_size <= dx.MAX_BYTES, "invalid binary extent")
            data = path.read_bytes()
            hashes[label] = sha256(data).hexdigest()
            return data

        geom = dx.parse(read(tag), True) if tag == "ms" else vertex(read(tag))
        prefix_decl(geom, offset)
        _, prefix = trace(geom.ops, slots[tag], 0)
        base, shifted = read("base"), read("shifted")
        fixed = lambda b: {k: v for k, v in dx.container(b, False).items() if k != b"DXIL"}
        require(fixed(base) == fixed(shifted), "changed signatures, PSV or feature flags")
        result = check_pixel(dx.parse(base, False), dx.parse(shifted, False), slots["ps"], offset)
        pairs.append({"stage": tag, "prefix_words": offset, "pixel_words": slots["ps"].width,
                      "prefix": prefix, "pixel": result, "sha256": hashes})
    require(files == {p.name for p in folder.glob("*.dxil")}, "unexpected shader inventory")
    return {"receipt_sha256": sha256(log).hexdigest(), "declined": declined, "pairs": pairs}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--log", type=Path)
    args = parser.parse_args()
    print(json.dumps(audit(args.folder, args.log), indent=2))
