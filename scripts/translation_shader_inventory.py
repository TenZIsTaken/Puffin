"""Inventory original VICPSHD1 containers and the stats01 heaviest shader set.

Run 'python -B scripts/translation_shader_inventory.py <private-lab>' with
blake3 installed. Reads only the trusted seed and stats01/profile.json.
Counts distinct inputs, independently of host cache variants and replacements.
A bitcode magic header does not prove a valid or PC-compatible LLVM module.
An XBCH record counts only after bounded expansion and native code-range checks.
No disassembly or shader data is written.
"""
import argparse
from collections import Counter
import json
from pathlib import Path
import re
import struct
import sys
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_wave_work import BUILD, MAX_BYTES


def require(condition, message):
    if not condition:
        raise ValueError(message)


def native_count(blob):
    # Mirror the envelope and stage record bounds in larp-shader/src/native.rs.
    require(len(blob) >= 24, "short XBCH")
    tag, version, packed, size = struct.unpack_from("<4sIQQ", blob)
    require((tag, version) == (b"XBCH", 3) and packed == len(blob) - 24
            and 120 <= size <= MAX_BYTES, "unsupported XBCH")
    inflater = zlib.decompressobj()
    try:
        raw = inflater.decompress(blob[24:], size + 1)
    except zlib.error as exc:
        raise ValueError("corrupt XBCH stream") from exc
    require(len(raw) == size and inflater.eof and not inflater.unused_data,
            "invalid XBCH extent")
    require(struct.unpack_from("<4sIQQ", raw) == (b"FSSM", 0x101, size - 16, 6),
            "unsupported FSSM")
    data = memoryview(raw)[16:]
    count = 0
    for at in (8, 16, 24, 32, 40, 48, 72, 96):
        rec, = struct.unpack_from("<Q", data, at)
        if rec == 0xDEADBEEFDEADBEEF:
            continue
        require(104 <= rec and rec + 84 <= len(data), "invalid stage record")
        start, length = struct.unpack_from("<QQ", data, rec)
        require(length > 0 and length % 4 == 0 and start + length <= len(data),
                "invalid native code extent")
        count += 1
    require(count, "empty native program")
    return count


def inspect(row):
    # Read the declared part and bitcode offsets. A magic sequence across
    # a DXBC digest boundary or in compressed data has no semantic meaning.
    require(len(row) >= 32 and row[:4] == b"DXBC", "missing DXBC")
    total, n = struct.unpack_from("<II", row, 24)
    header = 32 + n * 4
    require(header <= total == len(row) and 1 <= n <= 256, "invalid DXBC extent")
    parts = {}
    for at in struct.unpack_from(f"<{n}I", row, 32):
        require(header <= at <= total - 8, "invalid part offset")
        kind, length = struct.unpack_from("<4sI", row, at)
        require(at + 8 + length <= total and kind not in parts, "invalid DXBC part")
        parts[kind] = row[at + 8:at + 8 + length]
    dx = parts.get(b"DXIL", b"")
    require(len(dx) >= 24 and dx[8:12] == b"DXIL", "missing DXIL header")
    end = struct.unpack_from("<I", dx, 4)[0] * 4
    off, length = struct.unpack_from("<II", dx, 16)
    start = 8 + off
    require(24 <= start <= start + length <= end <= len(dx), "invalid bitcode extent")
    bitcode = dx[start:start + length]
    counts = Counter(containers=1, stat_parts=int(b"STAT" in parts),
                     ildb_parts=int(b"ILDB" in parts))
    if bitcode == b"NOBC":
        counts["nobc"] += 1
    elif bitcode.startswith(b"BC\xc0\xde"):
        counts["llvm_magic"] += 1
    else:
        counts["other_bitcode"] += 1
    if dx[24:start].startswith(b"XDAT"):
        counts["xdat"] += 1
        require(start >= 36, "short XDAT")
        n, = struct.unpack_from("<I", dx, 28)
        require(n <= 64 and 36 + 12 * n <= start, "invalid XDAT extent")
        for i in range(n):
            kind, at, length = struct.unpack_from("<3I", dx, 36 + i * 12)
            require(at + length <= end, "invalid XDAT entry")
            if kind == 13:
                counts["native_blobs"] += 1
                counts["native_programs"] += native_count(dx[at:at + length])
        if counts["native_blobs"]:
            counts["with_native"] += 1
            if counts["nobc"]:
                counts["nobc_with_native"] += 1
    return counts


def inventory(stream, wanted, digest):
    require(stream.read(8) == b"VICPSHD1", "unexpected stream")
    seen = {}
    all_rows = Counter()
    hot = Counter()
    rows = 0
    while header := stream.read(4):
        size = int.from_bytes(header, "little")
        require(len(header) == 4 and 0 < size <= MAX_BYTES, "invalid container length")
        row = stream.read(size)
        require(len(row) == size, "truncated container")
        rows += 1
        key = digest(row).hexdigest()
        prefix = key[:16]
        if prefix in seen:
            require(seen[prefix] == key, "ambiguous shader prefix")
            continue
        seen[prefix] = key
        counts = inspect(row)
        all_rows.update(counts)
        if prefix in wanted:
            hot.update(counts)
    require(rows and wanted <= seen.keys(), "empty archive or missing sampled shaders")
    fields = ("containers", "stat_parts", "ildb_parts", "nobc", "llvm_magic",
              "other_bitcode", "xdat", "native_blobs", "native_programs",
              "with_native", "nobc_with_native")
    return {"records": rows, "distinct": {k: all_rows[k] for k in fields},
            "heaviest": {k: hot[k] for k in fields}}


def sampled(report):
    require(report["build"] == BUILD and report["segment"] == "route",
            "wrong stats01 capture")
    keys = set()
    for name in report["heaviest"]:
        if pair := re.fullmatch(r"draws: (?:mesh|vertex) ([0-9a-f]{16}) \+ pixel ([0-9a-f]{16})", name):
            keys.update(pair.groups())
        elif dispatch := re.fullmatch(r"compute ([0-9a-f]{16})", name):
            keys.add(dispatch[1])
    require(keys, "no named shader marks")
    return keys


if __name__ == "__main__":
    from blake3 import blake3

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("lab", type=Path)
    root = parser.parse_args().lab
    wanted = sampled(json.loads((root / "runs/stats01/profile.json").read_bytes()))
    with (root / "seed/cache/pipelines/created-shaders.bin").open("rb") as stream:
        print(json.dumps(inventory(stream, wanted, blake3), indent=2))
