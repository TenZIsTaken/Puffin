"""Count potential single-table conversions in a frozen VSH5 shader cache.

Requires the Python blake3 package only for reading real cache entries. The
layout calculations are static. No shader is run, rewritten, or revalidated.
"""

import argparse
from collections import Counter
from dataclasses import dataclass
from hashlib import sha256
import json
from pathlib import Path
import re
import struct

STAGES = ("ls", "hs", "es", "gs", "vs", "ps", "ms", "cs")
SLOT_TABLES = 252
USER_ZERO = 6 + 0x10A
PROMOTED_SHIFTS = 6 + 0x10B
MAX_ENTRY = 16 << 20


def padded(n):
    return (n + 3) & ~3


@dataclass(frozen=True)
class Layout:
    stage: str
    users: tuple
    views: int
    tables: tuple
    bundle: int
    other_tables: int
    root_shifts: tuple = ()
    uav_shifts: tuple = ()

    def __post_init__(self):
        indices = [row[0] for row in self.users]
        registers = [row[0] for row in self.tables]
        if (indices != sorted(set(indices)) or registers != sorted(set(registers))
                or self.bundle > len(self.tables)
                or any(slot > 255 for _, slot, _, _ in self.users)
                or any(max(reg, slot, shape) > 255 for reg, slot, _, shape in self.tables)):
            raise ValueError("unexpected physical words or promoted table layout")

    @property
    def singles(self):
        return self.tables[:-self.bundle] if self.bundle >= 2 else self.tables

    def dimensions(self, dense):
        # Match pack_user_rows' size gate. The cache cannot prove its
        # instruction-level preconditions or host/replacement eligibility.
        last = self.users[-1][0] + 1 if self.users else 0
        if dense and last <= 64 and padded(len(self.users)) < padded(last):
            last = len(self.users)
        width = padded(last)
        cost = width + self.views + len(self.singles) + (self.bundle >= 2) + self.other_tables
        return last, width, cost


class Reader:
    def __init__(self, body):
        self.remaining = memoryview(body)

    def take(self, n):
        if n > len(self.remaining):
            raise ValueError("truncated VSH5 entry")
        head, self.remaining = self.remaining[:n], self.remaining[n:]
        return head

    def word(self):
        return struct.unpack("<I", self.take(4))[0]

    def blob(self):
        return self.take(self.word())

    def skip(self, width):
        n = self.word()
        self.take(n * width * 4)
        return n

    def quads(self):
        n = self.word()
        if n > 256:
            raise ValueError("oversized VSH5 interface")
        return tuple(struct.iter_unpack("<4I", self.take(n * 16)))


def decode(body):
    r = Reader(body)
    if r.take(4) != b"VSH5":
        raise ValueError("expected VSH5")
    stage = r.word()
    if stage >= len(STAGES) or r.blob()[:4] != b"DXBC":
        raise ValueError("unsupported stage or container")
    users = r.quads()
    r.skip(4)   # samplers
    r.skip(10)  # static samplers
    cbvs, srvs, uavs = r.blob(), r.blob(), r.blob()
    views = (2 * len(cbvs) + sum(1 if s == SLOT_TABLES else 2 for s in srvs)
             + sum(1 if s < 64 else 2 for s in uavs))
    r.skip(5)   # root-indexed views
    r.skip(2)   # half views
    r.take(12)  # half-access count and two LDS meeting counts
    r.skip(4)   # constant reads
    r.skip(2)   # slot views
    r.skip(3)   # promoted CBVs and constant-offset SRVs already in views
    root_shifts = tuple(reg - 128 for reg, _, _, _ in r.quads())
    tables = r.quads()
    bundle = r.word()
    samplers = r.skip(4)
    table_uavs = r.quads()
    packed, base = r.word(), r.word()
    if packed > 1 or base > 255 or r.remaining:
        raise ValueError("invalid VSH5 tail")
    uav_shifts = tuple(15 - base - reg for reg, _, _, s in table_uavs if s & 63 == 11)
    return Layout(STAGES[stage], users, views, tables, bundle,
                  samplers + bool(table_uavs), root_shifts, uav_shifts)


def verify(data, key):
    import blake3

    if len(key) != 32 or len(data) < 36:
        raise ValueError("invalid key or short VSH5 file")
    body, digest = data[:-32], data[-32:]
    if blake3.blake3(key + body).digest() != digest:
        raise ValueError("VSH5 key or entry digest mismatch")
    return decode(body)


def kind(encoded):
    if encoded == 11:
        return "raw"
    if encoded & 127 == 10:
        return "typed"
    if encoded == 2:
        return "float2d"
    if encoded & 127 in {1, 2, 4, 5, 6, 7}:
        return "other_texture"
    return "unknown"


def shift_offset(layout, bits=21):
    """An index may share one existing word only outside every bias field.

    Reserve raw table fields even inside bundles. Keep the complete gap
    between the low root fields and high SRV/UAV fields contiguous. Ignore
    smaller unused islands. Reject invalid fields instead of saturating.
    """
    if (bits not in (20, 21) or sum(row[2] == PROMOTED_SHIFTS for row in layout.users) != 1
            or any(kind(s) == "unknown" for _, _, _, s in layout.tables)):
        return None
    low = layout.root_shifts
    high = layout.uav_shifts + tuple(15 - t for t, _, _, s in layout.tables if s == 11)
    slots = low + high
    if not slots or min(slots) < 0 or max(slots) >= 16 or len(set(slots)) != len(slots):
        return None
    offset = 2 * (max(low, default=-1) + 1)
    return offset if offset + bits <= 2 * min(high, default=16) else None


def encode_shift(layout, bias_word, index, heap_size):
    """CPU oracle for a 21-bit field. The caller must prove live SRV ownership."""
    offset = shift_offset(layout)
    if (offset is None or not layout.singles or not 0 <= index < heap_size <= 1 << 21
            or not 0 <= bias_word < 1 << 32 or bias_word & (0x1fffff << offset)):
        raise ValueError("unsafe packed index")
    return bias_word | (index << offset)


def capacity(layout, count, mode):
    """Largest count with no root cost growth vs the same packing policy."""
    last, width, cost = layout.dimensions(mode.startswith("dense_"))
    if not count or not width or cost > 64:
        return 0, 0
    if mode == "shift_only":
        return int(shift_offset(layout) is not None), 0
    start = {"padded": width, "tail": last, "dense_tail": last, "dense_combined": last}[mode]
    packed = int(mode == "dense_combined" and shift_offset(layout) is not None)
    for k in range(count, 0, -1):
        growth = max(0, padded(start + k - packed) - width)
        if growth <= k:
            return k, growth
    return 0, 0


def whole_stages(entries):
    """Convert every emitted table SRV in a stage or leave it unchanged.

    No sharing with bias bits. Compare to the original sparse budget, then
    independently count the tighter subset that also fits the dense budget.
    """
    out = Counter()
    for x in entries:
        if not x.tables:
            continue
        if not x.users:
            out["excluded_without_user_data"] += 1
            continue
        out["candidates"] += 1
        n = len(x.tables)
        own = len(x.singles)
        bundle = int(x.bundle >= 2)
        removed = own + bundle
        _, original, before = x.dimensions(False)
        last, dense, dense_cost = x.dimensions(True)
        out["source_views"] += n
        out["source_bundles"] += bundle
        after = padded(last + n)
        if after > min(64, original + removed):
            out["over_budget"] += 1
            continue
        out["accepted"] += 1
        out["single_tables"] += own
        out["bundles"] += bundle
        out["bundle_only"] += not own
        out["bundle_holes"] += x.tables[-1][0] - x.tables[own][0] + 1 - x.bundle if bundle else 0
        out["indices"] += n
        out["with_raw"] += any(s == 11 for _, _, _, s in x.tables)
        out["with_raw_uavs"] += bool(x.uav_shifts)
        out["with_unknown_shape"] += any(kind(s) == "unknown" for _, _, _, s in x.tables)
        physical = before - original - removed + after
        out["whole_stage_over_64"] += physical > 64
        out["largest_new_block"] = max(out["largest_new_block"], after)
        out["largest_index_count"] = max(out["largest_index_count"], n)
        out["constants_original"] += original
        out["constants_dense"] += dense
        out["constants_indexed"] += after
        out["saved_vs_original"] += before - physical
        out["growth_vs_dense"] += physical - dense_cost
        out["fits_dense_budget"] += after <= min(64, dense + removed)
    return out


def report(entries):
    counts, categories = Counter(), Counter()
    policies = {}
    for layout in entries:
        counts["entries"] += 1
        counts["bundled"] += len(layout.tables) - len(layout.singles)
        if not layout.singles:
            continue
        counts["with_single"] += 1
        counts["singles"] += len(layout.singles)
        kinds = Counter(kind(s) for _, _, _, s in layout.singles)
        categories.update(kinds)
        codes = {r[2] for r in layout.users}
        counts["without_words"] += not layout.users
        counts["with_zero"] += USER_ZERO in codes
        counts["with_raw_missing_shifts"] += bool(kinds["raw"] and PROMOTED_SHIFTS not in codes)
        counts["shift_room_20"] += shift_offset(layout, 20) is not None
        counts["shift_room_21"] += shift_offset(layout) is not None
        counts["over_stage_cap"] += layout.dimensions(False)[2] > {"ps": 36, "cs": 64}.get(layout.stage, 28)
        counts["would_shrink"] += layout.dimensions(True)[1] < layout.dimensions(False)[1]
        for scope, count in (("float2d", kinds["float2d"]),
                             ("textures", kinds["float2d"] + kinds["other_texture"]),
                             ("raw", kinds["raw"]),
                             ("all", len(layout.singles) - kinds["unknown"])):
            variants = policies.setdefault(scope, {})
            for mode in ("padded", "tail", "dense_tail", "shift_only", "dense_combined"):
                k, growth = capacity(layout, count, mode)
                row = variants.setdefault(mode, Counter())
                row["source"] += count
                row["with_capacity"] += k > 0
                row["fully_covered"] += count == k > 0
                row["tables"] += k
                row["extra_constant_words"] += growth
                row["root_words_saved"] += k - growth
    return {"counts": counts, "single_shapes": categories, "policies": policies,
            "all_tables_per_stage": whole_stages(entries)}


def scan(folder, offset):
    entries, sample = [], sha256()
    shards = [f"{i:02x}" for i in range(offset, 256, 32)]
    for shard in shards:
        paths = sorted((folder / shard).iterdir())
        if not paths:
            raise ValueError("empty cache shard")
        for path in paths:
            if (not re.fullmatch("[0-9a-f]{62}", path.name) or not path.is_file()
                    or path.stat().st_size > MAX_ENTRY):
                raise ValueError("unexpected shader cache file")
            key = bytes.fromhex(shard + path.name)
            data = path.read_bytes()
            entries.append(verify(data, key))
            sample.update(key)
            sample.update(data[-32:])
    return {"shards": shards, "sample_sha256": sample.hexdigest(),
            "graphics_all_tables": whole_stages([x for x in entries if x.stage in {"vs", "ms", "ps"}]),
            "stages": {stage: report([e for e in entries if e.stage == stage])
                       for stage in STAGES if any(e.stage == stage for e in entries)}}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path, help="frozen cache/shaders folder")
    parser.add_argument("--offset", type=int, choices=range(32), default=0)
    args = parser.parse_args()
    print(json.dumps(scan(args.folder, args.offset), indent=2))
