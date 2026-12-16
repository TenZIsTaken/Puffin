"""Recover an independent 32-key LUT from validated original private programs."""
from hashlib import sha256
from pathlib import Path
import argparse
import json
import stat
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import translation_selector as scalar
import translation_wave_selector as paired

TABLE = "b26fe3c4f02abc16f19c2b35a420fcc9000eb16674b7750fc133b614c9767178"
SEAL = "cc77a21aee319174a23487b39201d4a91d907164dd1868bded856fca3ac4e7b2"
TRIAL = "c27854d7b5bcb103959fed6c6550ef278bb384d11b9f778b99568db2e68e295b"
EXPORTED = ("complete.txt","table.bin","scalar.before.dxil","scalar.after.dxil",
            "wave.before.dxil","wave.after.dxil")
NATIVE = ("scalar.native.dxil","wave.native.dxil")
need = scalar.require


def read(path, cap=1 << 20):
    info = path.lstat()
    need(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and 0 < info.st_size <= cap and
         not (getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT), "unsafe input")
    data = path.read_bytes()
    need(len(data) == info.st_size, "changed file")
    return data


def sha(data):
    return sha256(data).hexdigest()


def program(data):
    # Require the complete signed compute envelope. Do not treat this as
    # validation of arbitrary shaders. Only load a reviewed, sealed SDK export.
    need(128 < len(data) <= 1 << 20 and data[:4] == b"DXBC" and any(data[4:20])
         and struct.unpack_from("<II",data,20) == (1,len(data)), "unsigned or bad container")
    n, = struct.unpack_from("<I",data,28)
    need(1 <= n <= 16, "chunk count")
    offsets = struct.unpack_from(f"<{n}I", data,32)
    cursor = 32+4*n
    chunks = {}
    for start in offsets:
        need(cursor == start and start+8 <= len(data), "container hole")
        tag,size = struct.unpack_from("<4sI",data,start)
        cursor += size+8
        need(tag not in chunks and cursor <= len(data), "chunk overlap")
        chunks[tag] = data[start+8:cursor]
    dx = chunks[b"DXIL"]
    stage, length = struct.unpack_from("<II",dx,0)
    need(cursor == len(data) and stage == 0x50066 and length*4 == len(dx)
         and dx[8:12] == b"DXIL" and dx[24:28] == b"BC\xc0\xde", "expected a CS 6.6 module")


def generate(control, wave):
    # Evaluate both actual *untransformed* scalar graphs by following
    # their true/false edges. Do not derive native values from table.bin.
    arrays = []
    for source,pin in scalar.CONTROL.items():
        data = read(control/(source+".base.dxil"))
        need(sha(data) == pin, "wrong scalar control")
        arrays.append(tuple(scalar.ladder(scalar.decode(data)[2]).outputs))
    original = read(control/paired.FILE)
    trial = read(wave/paired.FILE)
    need(sha(trial) == TRIAL, "unreviewed voted trial")
    votes = paired.compare(original,trial)
    need(votes["votes_removed"] == 52 and len(votes["regions"]) == 2, "incomplete voted proof")
    _,words = paired.abi(scalar.decode(original)[1],scalar.decode(trial)[1])
    need(arrays[0] == arrays[1] == tuple(words), "voted or scalar source disagreement")
    binary = struct.pack("<32I",*arrays[0])
    need(sha(binary) == TABLE, "table changed")
    body = ",\n    ".join(f"0x{x:08x}u" for x in arrays[0])
    include = ("static const uint values[32] = {\n    "+body+"\n};\n").encode("ascii")
    stamp = dict(scalar=scalar.CONTROL, paired=votes, table_sha256=TABLE, include_sha256=sha(include),
                 hlsl_sha256=sha(read(Path(__file__).with_name("native.hlsl"))))
    return binary,include,(json.dumps(stamp,indent=2,sort_keys=True)+"\n").encode()


def seal(exports,out,table):
    files = {name:read(exports/name) for name in EXPORTED}
    need(files["complete.txt"] == b"selector_fixture=1\n" and files["table.bin"] == table,
         "incomplete fixture or palette mismatch")
    files.update((name,read(out/name)) for name in NATIVE)
    for name,data in files.items():
        if name.endswith(".dxil"):
            program(data)
    return identify(files)


def identify(files):
    need(tuple(files) == EXPORTED+NATIVE and len({files[name] for name in EXPORTED[2:]+NATIVE}) == 6,
         "missing or repeated shader including scalar / wave native")
    pins = {name:sha(data) for name,data in files.items()}
    identity = "".join(pin+"\n" for pin in pins.values()).encode("ascii")
    need(sha(identity) == SEAL, "changed or unreviewed kernel set")
    return dict(pins=pins,seal=SEAL)


def main():
    cli = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    cli.add_argument("control",type=Path)
    cli.add_argument("wave",type=Path)
    cli.add_argument("out",type=Path)
    cli.add_argument("--seal",type=Path,metavar="EXPORTED_KERNELS")
    args = cli.parse_args()
    table,include,stamp = generate(args.control,args.wave)
    header,receipt = args.out/"selector_values.hlsli",args.out/"proof.json"
    if args.seal is None:
        args.out.mkdir(exist_ok=False)
        header.write_bytes(include)
        receipt.write_bytes(stamp)
        print("selector_proof_sha256="+sha(stamp))
    else:
        need(read(header) == include and read(receipt) == stamp, "private native sources changed")
        print(json.dumps(seal(args.seal,args.out,table),sort_keys=True))


if __name__ == "__main__":
    main()
