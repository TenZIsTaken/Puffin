"""Create two pinned synthetic FSP1 inputs for the four-way fullscreen test.

This is a CPU-only conversion of the reviewed full-size seed-517 FSR1
fixture and SDK shader products. Never read a runtime directory or a capture.
"""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import struct
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import compact

PROGRAMS = {
    "vs": "8ec8687e66db55588e56fac421a900955e8c04c2151ef53a5ae6cf1d6de92e40",
    "A": "3f8f6d98b5080bb337212e0bde2cf40dd069fbb05be940c1905b0864f3c0258c",
    "B": "d19bd15493e848942477799f91ff90e70df2492ec2e47ab87d59b4b3e2be0faa",
    "C": "feb9de2a5845b07b7c99e7d156852258407cfa370544cfcdf7199f1cd969a7ab",
    "D": "9f2c42f524c9eee3ae5b75c292049670e3f9171520c95c4c3ec47570006f01f8",
}
MODES = ("legacy", "filmic")
ORIGINAL = ("db0e0699e590a98dfd97d2d1f0b550cdb84a6e3b672d3caf442d63ce4bb514fd",
            "5bc10906ad7f6ee9b3407d445c13b6b55f7a5f27d8bcb1b35954404dfcade582")
OUTPUT = ("4932024b0e30dad02e0021938512f5dd21b4043776c1bcf6861592247d042aab",
          "d232f020cd9365ef255073774824fff5332ea202fb9d6a4bbe009021cb6b00c3")
LANES = "f7b20e6200f52c1d60618d2bf688a30d573b8496cf4aff69e6f70d51245f58a3"


def require(value, reason):
    if not value:
        raise ValueError(reason)


def read(path, size):
    require(path.is_file() and path.stat().st_size == size, "unexpected size " + path.name)
    data = path.read_bytes()
    require(len(data) == size, "short read " + path.name)
    return data


def programs(fsr, trial):
    result = {}
    for key, path, size in (
        ("vs", fsr / "vertex.dxil", 1892), ("A", trial / "original.dxil", 16960),
        ("B", trial / "cbv.dxil", 15928), ("C", trial / "compact.dxil", 15116),
        ("D", fsr / "native.dxil", 15744),
    ):
        result[key] = read(path, size)
        require(sha256(result[key]).hexdigest() == PROGRAMS[key], "unexpected SDK program " + key)
    compact.audit_psv(result["C"])
    return result


def convert(blob, code, filmic):
    require(sha256(memoryview(blob)[:-32]).digest() == blob[-32:]
            and blob[-32:].hex() == ORIGINAL[filmic], "unreviewed FSR1 payload")
    require(struct.unpack_from("<4s4I", blob) == (b"FSR1", filmic, 2560, 1440, 517),
            "expected reviewed synthetic full-size draw")
    cursor = 20
    for key in ("vs", "A", "D"):
        size = struct.unpack_from("<I", blob, cursor)[0]
        cursor += 4
        require(blob[cursor:cursor + size] == code[key], "FSR1 shader identity")
        cursor += size
    resources = memoryview(blob)[cursor:-32]
    table = {}
    at = 0
    for i, pair in enumerate(compact.ENTRIES):
        kind, entry, _, _, _, length = struct.unpack_from("<6I", resources, at)
        at += 24
        require(entry == pair[0] * 32 + pair[1] and entry not in table, "wrong table entry")
        table[entry] = i
        if i in (3, 4, 5):
            shift = (4, 12, 8)[i - 3]
            require(kind == 1 and resources[at:at + shift] == b"\x7f" * shift, "missing raw prefix")
        at += length
    require(at == len(resources), "trailing or missing resource data")
    lanes = compact.packed([table[t * 32 + k] for t, k in compact.ENTRIES])
    require(sha256(lanes).hexdigest() == LANES, "lane order or padding")
    out = bytearray(b"FSP1" + blob[4:20] + struct.pack("<II", 1, 1))
    for name in ("vs", "A", "B"):
        out.extend(struct.pack("<I", len(code[name])))
        out.extend(code[name])
    out.extend(resources)
    digest = sha256(out).digest()
    require(digest.hex() == OUTPUT[filmic], "unexpected FSP1 payload")
    out.extend(digest)
    return out, lanes, sha256(resources).hexdigest()


def create(fsr, trial, out):
    code = programs(fsr, trial)
    out.mkdir(parents=True, exist_ok=False)
    for key, name in [("C", "compact.dxil"), ("D", "native.dxil")]:
        (out / name).write_bytes(code[key])
    resources = {}
    for filmic, mode in enumerate(MODES):
        pack, lanes, resources[mode] = convert(read(fsr / (mode + ".fsr"), 61739348), code, filmic)
        (out / (mode + ".fsr")).write_bytes(pack)
        if not filmic:
            (out / "lanes.bin").write_bytes(lanes)
        else:
            require(lanes == read(out / "lanes.bin", 96), "unequal layouts")
        del pack
    manifest = dict(synthetic=True, programs=PROGRAMS, lanes=LANES, seed=517, width=2560, height=1440,
                    resources=resources, fsr1=dict(zip(MODES, ORIGINAL)), fsp1=dict(zip(MODES, OUTPUT)))
    (out / "fixture.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    return manifest


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("fsr", type=Path, help="original full-size pack.py output")
    ap.add_argument("trial", type=Path, help="compact.py SDK output")
    ap.add_argument("out", type=Path, help="fresh private scratch folder")
    args = ap.parse_args()
    print(json.dumps(create(args.fsr, args.trial, args.out), indent=2))
