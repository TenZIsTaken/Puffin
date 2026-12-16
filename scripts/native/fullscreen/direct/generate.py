"""Stage and audit frozen FSP1 files plus one direct-binding SDK sidecar.

CPU only. Keep the FSP1 bytes unchanged, including the unused embedded
three-CBV predecessor. The direct executable reads B from bundle.dxil.
"""
from hashlib import sha256
import json
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from native.fullscreen import bundle
from native.fullscreen.standalone import generate as base

require = base.require
SHA = "021e3cfb92a1ee65b73f7962cdf96b3cd9b61be1d8fd32b8124c3568aa2e803b"
BLAKE = "30dfff441923b992c3cae67a454015a9f750df1bf45bfec142b4e6c3e440cfbe"
PROGRAMS = dict(base.PROGRAMS, B=SHA)
SHIFT = (4, 12, 8)
PACKED = 0x00080C04
SIZES = {"legacy.fsr": 61739540, "filmic.fsr": 61739540, "lanes.bin": 96,
         "compact.dxil": 15116, "native.dxil": 15744, "bundle.dxil": 15984}


def packet(blob, filmic):
    data = memoryview(blob)
    require(sha256(data[:-32]).digest() == blob[-32:] and blob[-32:].hex() == base.OUTPUT[filmic],
            "unknown FSP1 payload")
    require(struct.unpack_from("<4s6I", blob) == (b"FSP1", filmic, 2560, 1440, 517, 1, 1),
            "mode, size, seed or inline variant")
    cursor = 28
    for name in ("vs", "A", "B"):
        size, = struct.unpack_from("<I", blob, cursor)
        cursor += 4
        require(sha256(data[cursor:cursor+size]).hexdigest() == base.PROGRAMS[name], "embedded program")
        cursor += size

    words = {}
    # The old PS sees buffer shifts from the original 0-based view.
    # The native fixed control uses the logical suffix. Both live in the
    # same synthetic allocation with the original bytes retained.
    shapes = (0, 11, 10, 1, 2, 7, 4)
    for i, (table, index) in enumerate(bundle.ENTRIES):
        kind, word, _, _, _, size = struct.unpack_from("<6I", blob, cursor)
        cursor += 24
        require(word == table * 32 + index and word not in words and word < 76, "table layout")
        words[word] = i
        if i < 3:
            require(kind == 0 and size == (1360, 80, 64)[i], "CBV range")
        else:
            require(0 < kind < len(shapes) and shapes[kind] == bundle.KINDS[i - 3], "wrong SRV class")
            if i < 6:
                shift = SHIFT[i - 3]
                required = (4, 1524, 56)[i - 3] + shift
                require(size % 4 == 0 and size >= required
                        and data[cursor:cursor+shift] == b"\x7f" * shift, "raw prefix or extent")
        cursor += size
    require(cursor == len(blob) - 32 and len(words) == 26, "payload extent")
    slots = [words[t * 32 + n] for t, n in bundle.ENTRIES[3:]]
    return struct.pack("<24I", *slots, 0)


def check(folder, sdk=None, *, output=None):
    from blake3 import blake3
    if output is not None:
        output.mkdir(exist_ok=True)
        require(all(not (output / name).exists() for name in SIZES), "choose unused output paths")
    for name, size in SIZES.items():
        directory = sdk if sdk is not None and name == "bundle.dxil" else folder
        blob = base.read(directory / name, size)
        if name.endswith(".fsr"):
            require(packet(blob, int(name == "filmic.fsr")) == base.read(folder / "lanes.bin", 96),
                    "incorrect shader-visible descriptor identities")
        elif name == "lanes.bin":
            require(sha256(blob).hexdigest() == base.LANES and
                    blob == struct.pack("<24I", *range(3, 26), 0), "lane order or zero padding")
        elif name == "bundle.dxil":
            require(sha256(blob).hexdigest() == SHA and blake3(blob).hexdigest() == BLAKE, "bundle program")
            require(bundle.audit_psv(blob) == 30 and bundle.packed(SHIFT) == PACKED, "direct binding ABI")
        else:
            require(sha256(blob).hexdigest() == PROGRAMS["C" if name == "compact.dxil" else "D"],
                    "sidecar digest")
        if output is not None:
            with (output / name).open("xb") as f:
                f.write(blob)
    return dict(programs=PROGRAMS, embedded_unused=base.PROGRAMS["B"], raw_shifts=SHIFT,
                b131=PACKED, srv_slots=list(range(3, 26)), bundle_blake3=BLAKE)


if __name__ == "__main__":
    if len(sys.argv) != 4:
        raise SystemExit("usage: generate.py FROZEN_STANDALONE BUNDLE_DIR OUTPUT_DIR")
    print(json.dumps(check(Path(sys.argv[1]), Path(sys.argv[2]), output=Path(sys.argv[3])), indent=2))
