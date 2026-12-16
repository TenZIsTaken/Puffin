"""Find actual mesh/pixel pairings with truncated cached mesh signatures.

The frozen stats01 compiler key and known rule keys come from
translation_wave_work. Unknown or missing cache entries stay unclassified.
Never infer actual gameplay frequency from creation records.
"""

import argparse
from collections import defaultdict
from pathlib import Path
import struct

from translation_wave_work import MAX_BYTES, translated


def records(path, magic):
    with path.open("rb") as stream:
        if stream.read(8) != magic:
            raise ValueError("invalid stream")
        while header := stream.read(4):
            length = int.from_bytes(header, "little")
            if len(header) != 4 or not 0 < length <= MAX_BYTES:
                raise ValueError("invalid record length")
            data = stream.read(length)
            if len(data) != length:
                raise ValueError("truncated record")
            yield data


def pair(record):
    if len(record) < 2 or len(record) < 2 + 9 * record[0]:
        raise ValueError("incomplete stage table")
    end = 1 + 9 * record[0]
    if record[end] > 1 or (not record[end] and len(record) != end + 1):
        raise ValueError("invalid pipeline state flag")
    stages = dict(struct.iter_unpack("<BQ", record[1:end]))
    if len(stages) != record[0] or any(key > 7 for key in stages):
        raise ValueError("invalid stage table")
    if stages.keys() == {7, 1}:
        return f"{stages[7]:016x}", f"{stages[1]:016x}"
    return None


def outputs(data):
    if len(data) < 32 or data[:4] != b"DXBC":
        raise ValueError("invalid shader container")
    count = struct.unpack_from("<I", data, 28)[0]
    if count > 512 or 32 + 4 * count > len(data):
        raise ValueError("invalid part count")
    result = None
    end = 32 + 4 * count
    for offset in sorted(struct.unpack_from(f"<{count}I", data, 32)):
        if offset < end or offset + 8 > len(data):
            raise ValueError("invalid part offset")
        tag, length = struct.unpack_from("<4sI", data, offset)
        end = offset + 8 + length
        if end > len(data):
            raise ValueError("truncated part")
        if tag == b"OSG1":
            if length < 8 or result is not None:
                raise ValueError("invalid signature")
            result, first = struct.unpack_from("<II", data, offset + 8)
            if first < 8 or first + 32 * result > length:
                raise ValueError("invalid output table")
    if result is None:
        raise ValueError("missing output signature")
    return result


def select(lab):
    from blake3 import blake3

    folder = lab / "seed/cache/pipelines"
    pairs = defaultdict(set)
    for record in records(folder / "created-pipelines.bin", b"VICPSOS1"):
        if keys := pair(record):
            pairs[keys[0]].add(keys[1])
    seen, matches = {}, {}
    missing = 0
    for data in records(folder / "created-shaders.bin", b"VICPSHD1"):
        digest = blake3(data).hexdigest()
        key = digest[:16]
        if key not in pairs:
            continue
        if key in seen:
            if seen[key] != digest:
                raise ValueError("ambiguous digest")
            continue
        seen[key] = digest
        try:
            cached = translated(lab / "probe/cache/shaders", data, key, "ms", "shader.dxil")
        except FileNotFoundError:
            missing += 1
            continue
        before, after = outputs(data), outputs(cached)
        if before > after:
            matches[key] = (before, after)
    print(f"meshes={len(pairs)} pairs={sum(map(len, pairs.values()))} sources={len(seen)} "
          f"unclassified={missing + len(pairs) - len(seen)} truncated={len(matches)}")
    for key, (before, after) in sorted(matches.items()):
        for pixel in sorted(pairs[key]):
            print(f"{key}+{pixel} {before}->{after}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("lab", type=Path)
    select(parser.parse_args().lab)
