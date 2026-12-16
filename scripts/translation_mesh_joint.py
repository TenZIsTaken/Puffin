"""Independent check for the archived_joint_records Windows SDK test.

Use trusted private Puffin archives with their adjacent UTF-8 .log receipts.
Example from the lab's tests directory, using an absolute path to this script:

python -IB translation_mesh_joint.py joint-archive-01 --reference pilot-dynamic-01
    --common common-archive-01 --columns columns-archive-02
    --siblings mesh-sibling-01 --packed mesh-sharedtrial01

The accepted record has dense MS fields, exact finalized t252 DWORDs, padding,
the ordinary PS image at the widened offset, and two pre-biased byte offsets.
Even where MS and PS both use slot 0 entry 55, their representations differ.
The fallback reads the original MS fields and the same relocated PS image.
Neither stage may treat another stage's fields or padding as input.

This verifies emitted programs and their layout contract. A real host must
still prove current mirror contents, descriptor identity, byte ranges and
alignment, bias, address non-overflow, publication, lifetime and an atomic
choice of the complete pair. No runtime behavior or performance is inferred.
"""
import argparse
from dataclasses import asdict, dataclass, replace
from hashlib import sha256
import json
from math import sin
from pathlib import Path
import re
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_draw_packet as packet
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import require
import translation_mesh_projection as mesh
import translation_pixel_biased as pixel


# Anchors for the pre-existing controls only. See reference_digest below.
# This pins source selectors and register extents as well as executable bytes,
# without binding future SDK receipts to local paths, durations or test counts.
PILOT = {
    "4d13d75c51c8ffca+0fb6c60a7fb33330": "e65dd631b56d0b5445c2d046a2fa3265b0b1fe2ea837e086aead04ca5f743d2f",
    "adc5c689b0552cc2+64ea0f3428db6a24": "d27c0eadbdda42641fc996e0727100ec1717c7932219095b08ab4ea1a9f07167",
    "adc5c689b0552cc2+d3bf7d8dc468a3d7": "8fdf25afb54041cfa5a74986d2c3881bf9083fb5ac189162e4539744e7076fcc",
    "b7a81f5b96f4ca93+43e24028d4a1faef": "dab884a7ebe5fc0690522c695dff52c4bc4a7a783876aa38808984a530a88d12",
    "b7a81f5b96f4ca93+ee78da6862364ddd": "a5c8e3929150630ed048bd0fa1201be2f721052e8462ac4f58878a133d1ec893",
}
DECLINED = "b7a81f5b96f4ca93"


def digest(data):
    return sha256(data).hexdigest()


def dxbc_checksum(data):
    """MD5 compression with the DXBC final block, over bytes after the hash."""
    n = len(data)
    cut = n - n % 64
    tail = data[cut:] + b"\x80"
    size = struct.pack("<I", n*8)
    if len(tail) <= 56:
        tail = size + tail
    else:
        tail = tail.ljust(64, b"\0") + size
    tail = tail.ljust(60 if len(tail) <= 60 else 124, b"\0") + struct.pack("<I", n*2+1)
    state = (0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476)
    shifts = ((7, 12, 17, 22), (5, 9, 14, 20), (4, 11, 16, 23), (6, 10, 15, 21))
    k = [int(abs(sin(i+1)) * 2**32) for i in range(64)]
    mask = (1 << 32)-1
    for block in struct.iter_unpack("<16I", data[:cut]+tail):
        a, b, c, d = state
        for i in range(64):
            if i < 16:
                f, j = (b & c) | (~b & d), i
            elif i < 32:
                f, j = (d & b) | (~d & c), 5*i+1
            elif i < 48:
                f, j = b ^ c ^ d, 3*i+5
            else:
                f, j = c ^ (b | ~d), 7*i
            x = (a + f + k[i] + block[j % 16]) & mask
            s = shifts[i//16][i % 4]
            a, b, c, d = d, (b + ((x << s) | (x >> (32-s)))) & mask, b, c
        state = tuple((x + y) & mask for x, y in zip(state, (a, b, c, d), strict=True))
    return struct.pack("<4I", *state)


def reference_digest(pair, layout, slots, sibling, common, ms, base, shifted, biased, projected):
    content = [pair, asdict(layout), asdict(slots["ms"]), asdict(slots["ps"]), sibling, asdict(common),
               [digest(blob) for blob in (ms, base, shifted, biased, projected)]]
    return digest(json.dumps(content, sort_keys=True, separators=(",", ":")).encode())


def read(path):
    require(path.is_file() and not path.is_symlink(), f"missing or indirect file {path.name}")
    with path.open("rb") as stream:
        data = stream.read(dx.MAX_BYTES + 1)
    require(0 < len(data) <= dx.MAX_BYTES, f"bad archive member length {path.name}")
    return data


def sdk_log(text, test):
    rows = text.splitlines()
    passed = [line for line in rows if line.startswith("test ")]
    require(rows.count("running 1 test") == 1 and len(passed) == 2
            and re.fullmatch(r"test emit::bitcode::[\w:]+::" + test + r" \.\.\. ok", passed[0])
            and re.fullmatch(r"test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; "
                             r"\d+ filtered out; finished in [0-9.]+s", passed[1])
            and text.rstrip().endswith(passed[1])
            and not any(bad in text for bad in ("panicked at", "FAILED", "error:")),
            f"missing or failed single SDK test {test}")


@dataclass(frozen=True)
class Record:
    start: int
    entries: tuple
    ps: pixel.CommonPlan

    def __post_init__(self):
        require(0 < self.start <= mesh.MS_CAP and 0 < len(self.entries) == len(set(self.entries)) <= mesh.MAX_KEYS
                and all(0 <= slot < 64 and 0 <= e < mesh.LIST_MOST for slot, e in self.entries)
                and mesh.padded(self.start + len(self.entries)) == self.ps.offset <= mesh.MS_CAP
                and self.ps.offset > mesh.padded(self.start) and self.ps.width <= 64,
                "bad mesh range or shared record size")

    def receipt(self, pair):
        def fields(rows):
            return ",".join(":".join(map(str, row)) for row in rows)
        p = self.ps
        return (f"joint {pair} start={self.start} entries={fields(self.entries)} offset={p.offset}"
                f" suffix={p.suffix} width={p.width} heap={p.heap} raw={fields(p.raw)}"
                f" selectors={fields(p.selectors)}")

    def fields(self):
        # Separate names even for identical title (slot, entry) pairs.
        fields = {self.start+i: ("t252", s, e) for i, (s, e) in enumerate(self.entries)}
        for i, (reg, bound) in enumerate(self.ps.raw):
            selector, = [(s, e) for r, s, e, n in self.ps.selectors if (r, n) == (reg, bound)]
            fields[self.ps.suffix+i] = ("biased_byte", *selector, reg, bound)
        return fields


def compose(key, layout, slots, sibling, common):
    require(set(slots) == {"ms", "ps"}, "expected unlinked MS and PS")
    ms, ps = slots["ms"], slots["ps"]
    start = len(layout.users)
    require(ms.width == layout.width == common.offset and ms.zero == layout.zero
            and ms.mask == (1 << start)-1 and ps.mask == (1 << ps.mask.bit_length())-1
            and ms.width + ps.width == common.suffix == 20 and common.heap == 1,
            "prior slot or common selector contract differs")
    require((sibling is None) == (key == DECLINED), "incorrect refusal")
    if sibling is None:
        return None
    entries, width = sibling
    tables = {slot for _, slot, kind, _ in layout.users if kind == "Table"}
    require(all(slot in tables for slot, _ in entries) and layout.cost(len(entries)) <= mesh.MS_CAP,
            "unavailable table or root capacity")
    return Record(start, tuple(entries), replace(common, offset=width, suffix=width+ps.width))


def receipt(text, plans):
    sdk_log(text, "archived_joint_records")
    require(plans.keys() == PILOT.keys() and all((p is None) == key.startswith(DECLINED + "+")
                                                for key, p in plans.items()), "wrong joint cohort")
    expected = [plans[k].receipt(k) if plans[k] else f"joint-refused {k} reason=mesh" for k in PILOT]
    expected.append("joint-summary pairs=5 accepted=3 refused=2")
    rows = text.splitlines()
    actual = [line for line in rows if line.lstrip().startswith("joint")]
    require(actual == expected and rows.index("running 1 test") < rows.index(expected[0])
            and rows.index(expected[-1]) < next(i for i, row in enumerate(rows) if row.startswith("test "))
            and not any(row.startswith(("skipped ", "declined ", "biased ", "biased-common ", "sibling "))
                        for row in rows), "joint receipt differs from earlier independent controls")


def inventory(folder, plans):
    files = {}
    for pair, plan in plans.items():
        labels = ["ordinary.ms", "ordinary.ps"]
        if plan:
            labels.extend(("joint.ms", "fallback.ps", "joint.ps"))
        stem = pair.replace("+", ".")
        files[pair] = {label: folder/f"{stem}.{label}.dxil" for label in labels}
    wanted = {path.name for row in files.values() for path in row.values()}
    require({p.name for p in folder.iterdir()} == wanted, "unexpected joint inventory")
    return files


def shifted_check(base, fallback, slots, offset):
    def fixed(blob):
        return {k: v for k, v in dx.container(blob, False).items() if k != b"DXIL"}
    require(base != fallback and fixed(base) == fixed(fallback), "fallback signature or PSV changed")
    return packet.check_pixel(dx.parse(base, False), dx.parse(fallback, False), slots["ps"], offset)


def check_pair(pair, plan, slots, files, original, sibling, proof):
    data = {key: read(path) for key, path in files.items()}
    ms, base, old_shifted = original
    require(ms == data["ordinary.ms"] and base == data["ordinary.ps"], "ordinary stages differ")
    first = pair.split("+")[0]
    geom = dx.parse(ms, True)
    packet.prefix_decl(geom, slots["ms"].width)
    _, prefix = packet.trace(geom.ops, slots["ms"], 0)
    require(dx.dead_columns(geom, dx.parse(base, False)) == dx.EXPECTED[first],
            "unexpected unlinked interface")
    result = {"sha256": {k: digest(v) for k, v in data.items()}, "ordinary_ms": prefix}
    if not plan:
        require(proof["sibling"] == "declined" and not sibling, "unexpected projected mesh")
        return dict(result, refused="mesh")
    p = plan.ps
    require(ms != sibling == data["joint.ms"] and proof["sibling"]["sha256"] == digest(sibling)
            and proof["sibling"]["b0_dwords"] == p.offset
            and tuple(proof["sibling"]["slot_entries"]) == plan.entries,
            "mesh differs from independent projected program")
    fallback, joint = data["fallback.ps"], data["joint.ps"]
    require(old_shifted != fallback and fallback != joint, "old offset or missing biased form")
    for blob in (fallback, joint):
        require(blob[4:20] == dxbc_checksum(blob[20:]), "damaged DXBC header or payload")
    # Check both PS arms transitively against the same ordinary unshifted PS.
    # Use the same enlarged offset even for fallback draws with a short MS.
    relocated = shifted_check(base, fallback, slots, p.offset)
    biased = pixel.check_pair(fallback, joint, slots["ps"], p)
    return dict(result, offset=p.offset, suffix=p.suffix, width=p.width, fields=plan.fields(),
                retained=sorted(p.complete.regs - p.regs), fallback=relocated, pixel=biased,
                removed_t252=proof["sibling"]["removed_t252"])


def audit(folder, reference, common, columns, siblings, packed):
    logs = {}

    def log(directory, name):
        raw = read(directory.with_name(directory.name+".log"))
        logs[name] = digest(raw)
        text = raw.decode("utf8")
        sdk_log(text, name)
        return text

    joint = log(folder, "archived_joint_records")
    prior, failures = packet.receipt(log(reference, "archived_relocate_pixel"))
    earlier, _ = pixel.receipt(log(common, "archived_fed_packets"), common=True)
    layouts = mesh.layouts(log(columns, "archived_column_pairs"))
    status = mesh.sibling_status(log(siblings, "archived_table_siblings"))
    require(not failures and len(prior) == 11 and earlier.keys() == PILOT.keys()
            and {k for k in prior if k.split("+")[0] in layouts} == PILOT.keys(),
            "old pilot or selector coverage changed")
    plans = {}
    controls = {}
    for pair in PILOT:
        key = pair.split("+")[0]
        spec = earlier[pair]
        stem = pair.replace("+", ".") + f".{spec.offset}"
        ordinary = tuple(read(reference/f"{stem}.{tag}.dxil") for tag in ("ms", "base", "shifted"))
        biased = read(common/f"{stem}.biased.dxil")
        sibling = read(siblings/f"{key}.sibling.dxil") if status[key] else b""
        require(reference_digest(pair, layouts[key], prior[pair], status[key], spec,
                                 *ordinary, biased, sibling) == PILOT[pair], "unrecognized control archive")
        require(ordinary[0] == read(siblings/f"{key}.base.dxil"), "mesh translation changed")
        plans[pair] = compose(key, layouts[key], prior[pair], status[key], spec)
        controls[pair] = (ordinary, sibling)
    receipt(joint, plans)
    files = inventory(folder, plans)
    # Reconstruct the exact supported t252 transformations, including the
    # negative decision. Independently validate the old non-widened PS pair.
    proofs = mesh.analyze(columns, packed, siblings)["mesh"]
    pixel.audit(common, reference, common=True)
    results = {}
    for pair, plan in plans.items():
        results[pair] = check_pair(pair, plan, prior[pair], files[pair], *controls[pair],
                                   proofs[pair.split("+")[0]])
    return dict(log_sha256=logs, accepted=3, refused=2, pairs=results, score=False)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    for flag in ("reference", "common", "columns", "siblings", "packed"):
        parser.add_argument("--" + flag, type=Path, required=True)
    print(json.dumps(audit(**vars(parser.parse_args())), indent=2, sort_keys=True))
