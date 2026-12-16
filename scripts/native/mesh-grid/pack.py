"""Write the eight checked synthetic input sets. No title data goes in the pack."""
import argparse
from hashlib import sha256
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys

import scanline

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import translation_mesh_exports as model
from translation_mesh_prefix_audit import Mesh, require, stamp
from translation_wave_work import kind


HEAP = (*range(11), model.ROOT, model.TABLE)
KINDS = (1, 10, *(11,) * 8, 1, 11, 11)
WORDS = (16384, 64, 2048, 512, 64, 16, 128, 128, 128, 64, 16384, 4096, 128)
SHA = "9a36eee03458daaf94108b4cd50de8c69be9245b533aad2fba4d3fd22cd20aea"


def u32(*values):
    return struct.pack(f"<{len(values)}I", *values)


def address_check(text):
    """In the approved control only texture coordinates may use rounded FP.

    Follow definitions in forward order, including incoming phi operands.
    Loads preserve their bits. Propagate dependence from every floating-point
    arithmetic result and every conversion of one. A direct compare or uint
    conversion of a loaded float can only come from the fixed checked inputs.
    The two branches using a float compare read the same raw +0 from slot 3.
    No varying arithmetic may select an unbounded descriptor index.
    """
    m = Mesh(text)
    dependent = set()
    texture = descriptors = 0
    for rows in m.g.code.values():
        for v, op, args in rows:
            name = kind(op)
            if name == "phi":
                args = tuple(map(int, re.findall(r"\[ %(\d+),", op)))
            fp_alu = (name in ("fmul", "fdiv", "fadd", "fsub", "uitofp", "sitofp",
                               "legacyF32ToF16", "legacyF16ToF32")
                      or name in ("binary", "tertiary", "unary") and "call float " in op)
            tainted = fp_alu or any(src in dependent for src in args)
            if tainted and v is not None:
                dependent.add(v)
            if name == "createHandleFromHeap":
                descriptors += 1
            if name in ("br", "createHandleFromHeap", "rawBufferLoad", "bufferLoad",
                        "cbufferLoadLegacy", "getDimensions", "setMeshOutputCounts"):
                require(not tainted, f"rounded arithmetic reaches {name}")
            if name == "textureLoad":
                require(args[0] not in dependent, "rounded arithmetic selects texture")
                texture += 1
    require((texture, descriptors) == (1, 13), "unexpected resource operations")


def encode(report):
    cases = report["cases"]
    require(len(cases) == 8 and report["groups"] == 32, "case count")
    out = bytearray(b"MSGRID01")
    for case in cases:
        counts = [row["counts"] for row in case["groups"]]
        require(len(counts) == 4, "four groups required")
        data = model.pack(counts, case["typed"], case["bias"])
        require(stamp([(k, v.kind, v.data) for k, v in sorted(data.resources.items())]) ==
                case["synthetic_sha256"], "data changed after interpretation")
        out += u32(int(data.typed), data.bias)
        out += u32(*data.resources[model.USER].data)
        for pair in counts:
            out += u32(*pair)
        for key, typ, size in zip(HEAP, KINDS, WORDS, strict=True):
            r = data.resources[key]
            require(r.kind == typ and len(r.data) == size, "descriptor shape")
            require(all(row["max_exclusive_bytes"].get(str(key), 0) <= 4 * size
                        for row in case["groups"]), "view too short")
            out += u32(typ, size, *r.data)
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("trial", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--dxc", type=Path, default=shutil.which("dxc"))
    args = parser.parse_args()
    require(args.dxc and args.dxc.is_file(), "supply the SDK dxc path")
    report = model.audit(args.control, args.trial, args.dxc)
    for row in scanline.compare_cases(report["cases"]):
        print(row)
    path = args.control / f"{model.STAGE}.packed.dxil"
    require(sha256(path.read_bytes()).hexdigest() == model.APPROVED[0], "changed control")
    address_check(subprocess.run([str(args.dxc), "-dumpbin", str(path)], capture_output=True,
                                 text=True, timeout=20, check=True).stdout)
    out = encode(report)
    digest = sha256(out).hexdigest()
    require(digest == SHA, f"unexpected input pack {digest}")
    with args.out.open("xb") as f:
        f.write(out)
    print(f"groups={report['groups']} bytes={len(out)} sha256={digest}")


if __name__ == "__main__":
    main()
