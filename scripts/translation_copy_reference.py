"""Read-only PFCP0001/2 validation and independent last-writer reconstruction.

Requires the blake3 Python package. Resource IDs are local to a single list.
The inventory contains planner inputs. Output counts and scatter possibilities
are predictions until independently compared with an execution of the planner.
"""

import argparse
from collections import Counter, defaultdict
from hmac import compare_digest
import json
from pathlib import Path
from struct import Struct
from typing import NamedTuple


HEADER = Struct("<8sQI")
LIST = Struct("<III")
COUNT = Struct("<I")
ROW = Struct("<IIIQQQ")
FRAMES, MAX_LISTS, MAX_ROWS, MAX_BATCH = 64, 8192, 262144, 65536
U32, U64 = (1 << 32) - 1, (1 << 64) - 1
MAX_SIZE = HEADER.size + MAX_LISTS * (LIST.size + 3 * COUNT.size) + MAX_ROWS * ROW.size + LIST.size + 32
CLASSES = ("heap", "object", "taken", "pieces")


class Row(NamedTuple):
    kind: int
    dst: int
    src: int
    at: int
    offset: int
    size: int


def check(valid, reason):
    if not valid:
        raise ValueError(reason)


def blake3(data=b""):
    try:
        from blake3 import blake3 as new
    except ImportError as exc:
        raise ValueError("install the blake3 package for PFCP verification") from exc
    return new(data)


def check_phase(batches):
    """A nonempty subsequence of the early or late drain, kept in execution order."""
    kinds = []
    for batch in batches:
        classes = {row.kind for row in batch}
        if classes == {0}:
            check(len({row.dst for row in batch}) == 1, "multiple fed heaps")
            kinds.append("heap")
        elif classes == {3}:
            kinds.append("pieces")
        elif classes <= {1, 2}:
            kinds.append("owned")
        else:
            raise ValueError("mixed drain classes")
    active = set(kinds)
    for order in (("heap", "pieces", "owned"), ("pieces", "owned", "heap")):
        if [kind for kind in order if kind in active] == kinds:
            return
    raise ValueError("invalid phase order")


def inventories(data):
    """Authenticate the entire file first, then enforce capture and send invariants."""
    check(HEADER.size + 44 <= len(data) <= MAX_SIZE, "invalid inventory size")
    body = memoryview(data)[:-32]
    check(compare_digest(blake3(body).digest(), data[-32:]), "BLAKE3 mismatch")
    magic, start, frames = HEADER.unpack_from(body)
    max_batches = {b"PFCP0001": 2, b"PFCP0002": 3}.get(magic)
    check(max_batches and 0 < start <= U64 - FRAMES and frames == FRAMES, "invalid header")
    limit = len(body) - LIST.size
    marker, lists, rows = LIST.unpack_from(body, limit)
    check(marker == U32 and FRAMES <= lists <= MAX_LISTS and lists <= rows <= MAX_ROWS, "invalid trailer")
    pos = HEADER.size

    def take(layout):
        nonlocal pos
        check(pos + layout.size <= limit, "short batch or row")
        values = layout.unpack_from(body, pos)
        pos += layout.size
        return values

    previous = -1
    seen = 0
    for _ in range(lists):
        frame, count, ids = take(LIST)
        check(frame < FRAMES and previous <= frame <= previous + 1, "missing or unordered frame")
        previous = frame
        check(1 <= count <= max_batches and 2 <= ids <= 2 * MAX_BATCH * count, "invalid grouping or ID count")
        sources, targets = set(), set()
        batches = []
        for _ in range(count):
            n, = take(COUNT)
            check(1 <= n <= MAX_BATCH and n <= rows - seen, "invalid batch count")
            seen += n
            batch = []
            for _ in range(n):
                row = Row(*take(ROW))
                check(row.kind < len(CLASSES) and row.dst < ids and row.src < ids, "bad copy class or rank")
                check(row.size and max(row.at, row.offset) + row.size <= U64, "empty or overflowing range")
                sources.add(row.src)
                check(row.dst not in targets, "drains share a destination")
                batch.append(row)
            targets.update(row.dst for row in batch)
            batches.append(batch)
        check(sources.isdisjoint(targets), "staging and destination ranks intersect")
        check(len(sources) + len(targets) == ids, "missing ranked resource")
        if magic == b"PFCP0002":
            check_phase(batches)
        elif count == 2:
            owned, heap = batches
            check(len(owned) * len(heap) <= 4096 and all(o.kind in (1, 2) and o.dst != heap[0].dst for o in owned)
                  and all(h.kind == 0 and h.dst == heap[0].dst for h in heap), "invalid paired list")
        yield frame, ids, batches
    check(previous == FRAMES - 1 and seen == rows and pos == limit, "incomplete frames, counts or trailing data")


def survivors(rows):
    """Paint compressed cells in reverse order. Each cell is assigned once.

    The resulting spans are sorted by destination and address. Keep original
    writer boundaries until emission, even for identical affine source maps.
    """
    groups = defaultdict(list)
    for i, row in enumerate(rows):
        groups[row.dst].append(i)
    for dest in sorted(groups):
        indices = groups[dest]
        if len(indices) == 1:
            yield rows[indices[0]]
            continue
        coords = sorted({x for i in indices for x in (rows[i].at, rows[i].at + rows[i].size)})
        rank = {x: i for i, x in enumerate(coords)}
        following = list(range(len(coords)))
        owners = [-1] * (len(coords) - 1)

        def vacant(i):
            while i != following[i]:
                following[i] = following[following[i]]
                i = following[i]
            return i

        for writer in reversed(indices):
            row = rows[writer]
            cell = vacant(rank[row.at])
            end = rank[row.at + row.size]
            while cell < end:
                owners[cell] = writer
                following[cell] = vacant(cell + 1)
                cell = following[cell]
        cell = 0
        while cell < len(owners):
            writer = owners[cell]
            first = cell
            cell += 1
            while cell < len(owners) and owners[cell] == writer:
                cell += 1
            if writer != -1:
                row = rows[writer]
                at, end = coords[first], coords[cell]
                check(row.at <= at < end <= row.at + row.size, "writer does not cover span")
                yield Row(row.kind, dest, row.src, at, row.offset + at - row.at, end - at)


def merge(rows):
    current = None
    for row in rows:
        if (current is not None and current[:3] == row[:3] and current.at + current.size == row.at
                and current.offset + current.size == row.offset):
            current = current._replace(size=current.size + row.size)
        else:
            if current is not None:
                yield current
            current = row
    if current is not None:
        yield current


def resolve(rows):
    # Determine direct emission order independently of the winning intervals.
    ends = {}
    ordered = grouped = True
    previous = -1
    for r in rows:
        grouped &= previous <= r.dst
        previous = r.dst
        ordered &= ends.get(r.dst, 0) <= r.at
        ends[r.dst] = r.at + r.size
    route = "spans"
    if ordered and grouped:
        route = "linear"
    elif ordered and len(rows) >= 16 and len(ends) <= 8:
        route = "interleaved"
    spans = list(survivors(rows))
    canonical = list(merge(spans))
    emitted = canonical if route == "spans" else list(merge(rows))
    if route != "spans":
        sorted_emitted = sorted(emitted, key=lambda r: (r.dst, r.at))
        check(list(merge(sorted_emitted)) == canonical, "direct output changed source mapping")

    # Cross-check with the union of input intervals, independent of ownership.
    high = {}
    union = 0
    for row in sorted(rows, key=lambda r: (r.dst, r.at)):
        end = row.at + row.size
        before = high.get(row.dst, 0)
        union += max(0, end - max(before, row.at))
        high[row.dst] = max(before, end)
    prior = {}
    for row in canonical:
        check(prior.get(row.dst, 0) <= row.at, "overlapping canonical writes")
        prior[row.dst] = row.at + row.size
    check(all(sum(r.size for r in stage) == union for stage in (spans, canonical, emitted)),
          "destination coverage changed")
    return route, spans, emitted, canonical


def scatter(rows, emitted):
    """Eligibility only. Successful scatter sends bypass the copy capture hook."""
    if len(rows) < 64:
        return "small"
    if any(r.kind != 0 or r.dst != rows[0].dst for r in rows):
        return "class_or_target"
    if any((r.at | r.offset | r.size) & 3 for r in rows):
        return "alignment"
    if any(max(r.at, r.offset) + r.size > U32 for r in rows):
        return "address_limit"
    counts = Counter()
    for row in emitted:
        counts[row.src] += (row.size + 16383) // 16384
    entries = sum(counts.values())
    if not entries or entries > U32 // 16:
        return "entry_limit"
    return dict(batches=1, input_rows=len(rows), copies=len(emitted), bytes=sum(r.size for r in emitted),
                groups=len(counts), entries=entries, entry_bytes=16 * entries,
                dispatches=sum((n + 65534) // 65535 for n in counts.values()))


def analyze(data):
    normalized = blake3()
    classes = [Counter(input=0, input_bytes=0, spans=0, spans_bytes=0, emitted=0, emitted_bytes=0,
                       canonical=0, canonical_bytes=0) for _ in CLASSES]
    frames = [Counter() for _ in range(FRAMES)]
    frame_copies = [[0] * len(CLASSES) for _ in frames]
    frame_bytes = [[0] * len(CLASSES) for _ in frames]
    routes = Counter(linear=0, interleaved=0, spans=0)
    by_route = {name: Counter() for name in routes}
    eligible = Counter(batches=0, input_rows=0, copies=0, bytes=0, groups=0, entries=0,
                       entry_bytes=0, dispatches=0)
    split, refused = eligible.copy(), Counter()
    for frame, ids, batches in inventories(data):
        f = frames[frame]
        f["lists"] += 1
        f["paired"] += len(batches) == 2
        if len(batches) == 3:
            f["triples"] += 1
        normalized.update(LIST.pack(frame, len(batches), ids))
        for rows in batches:
            f["batches"] += 1
            route, spans, emitted, canonical = resolve(rows)
            routes[route] += 1
            normalized.update(COUNT.pack(len(canonical)))
            normalized.update(b"".join(ROW.pack(*row) for row in canonical))
            for label, stage in (("input", rows), ("spans", spans), ("emitted", emitted), ("canonical", canonical)):
                f[label] += len(stage)
                field = label + "_bytes"
                total = 0
                for row in stage:
                    classes[row.kind][label] += 1
                    classes[row.kind][field] += row.size
                    if label == "emitted":
                        frame_copies[frame][row.kind] += 1
                        frame_bytes[frame][row.kind] += row.size
                    total += row.size
                f[field] += total
                by_route[route][label] += len(stage)
                by_route[route][field] += total
            projection = scatter(rows, emitted)
            if isinstance(projection, str):
                refused[projection] += 1
            else:
                (eligible if len(batches) == 1 else split).update(projection)
    _, start, _ = HEADER.unpack_from(data)
    counts = Counter()
    for i, frame in enumerate(frames):
        check(frame["lists"] > 0 and frame["spans_bytes"] == frame["canonical_bytes"] == frame["emitted_bytes"],
              "frame coverage mismatch")
        check(sum(frame_copies[i]) == frame["emitted"] and sum(frame_bytes[i]) == frame["emitted_bytes"],
              "per-frame class totals differ")
        counts.update(frame)
    check(counts["input_bytes"] <= U64, "aggregate byte overflow")
    for c in [counts, *classes, *by_route.values()]:
        check(c["input_bytes"] >= c["spans_bytes"] == c["emitted_bytes"] == c["canonical_bytes"],
              "class byte mismatch")
        c["overwritten_bytes"] = c["input_bytes"] - c["emitted_bytes"]
    return dict(input_blake3=bytes(data[-32:]).hex(), output_blake3=normalized.hexdigest(), first_frame=start,
                frames=FRAMES, totals=counts, routes=routes, by_route=by_route, classes=dict(zip(CLASSES, classes)),
                class_order=CLASSES,
                scatter=dict(single=eligible, requires_split=split, rejected=refused),
                per_frame=[dict(frame=start + i, copies_by_class=frame_copies[i], bytes_by_class=frame_bytes[i],
                                **row) for i, row in enumerate(frames)])


def read(path):
    with Path(path).open("rb") as f:
        return analyze(f.read(MAX_SIZE + 1))


def verify(report, digest=None, copies=None, sizes=None):
    if digest is not None:
        check(report["output_blake3"] == digest.lower(), "canonical output digest differs")
    for name, expected in (("emitted", copies), ("emitted_bytes", sizes)):
        if expected is not None:
            actual = [report["classes"][kind][name] for kind in CLASSES]
            check(actual == list(expected), f"{name} differs by class, expected {expected}, got {actual}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inventory", type=Path)
    parser.add_argument("--per-frame", action="store_true", help="print all 64 validated frames")
    parser.add_argument("--expect-output-blake3")
    parser.add_argument("--expect-copies", type=int, nargs=4, help="heap, object, taken, pieces")
    parser.add_argument("--expect-bytes", type=int, nargs=4, help="heap, object, taken, pieces")
    args = parser.parse_args()
    try:
        result = read(args.inventory)
        verify(result, args.expect_output_blake3, args.expect_copies, args.expect_bytes)
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
    if not args.per_frame:
        del result["per_frame"]
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
