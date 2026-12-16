"""Reconcile versioned Object accounting. This is a byte projection only."""
import argparse
from collections import Counter
import json
from pathlib import Path
import re

from translation_variants import check_mouse_activity, check_route, require, stamp


MARK = "Object snapshot delta projections after real sends (LARP_OBJECT_DELTAS)"
SHAPES = dict(limits=3, cache=5, batches=6, input=9, skipped=8, rejected=8,
              coverage=5, matched=(3, 6), plans=(3, 6), sizes=(3, 8))


def dimensions(data, shape):
    if type(shape) is int:
        return (isinstance(data, list) and len(data) == shape
                and all(type(v) is int and 0 <= v < 2**64 for v in data))
    return isinstance(data, list) and len(data) == shape[0] and all(dimensions(v, shape[1]) for v in data)


def decode(line):
    fields = re.findall(r"\b([a-z]+)=(\[[0-9 ,\[\]]+\]|[a-z]+|[0-9]+)(?=\s|$)", line.split(MARK, 1)[1])
    row = {name: json.loads(value) for name, value in fields}
    require(len(row) == len(fields) and row.keys() == {*SHAPES, "frames", "consistent"}, "expected all accounting fields")
    require(row["consistent"] is True and type(row["frames"]) is int and 0 < row["frames"] <= 10000,
            "invalid accounting window")
    require(all(dimensions(row[k], v) for k, v in SHAPES.items()), "accounting dimension")
    count, payload, admitted, kept, _, opened, open_bytes, faults, _ = row["input"]
    require(not faults and count >= max(admitted, opened) and payload >= open_bytes, "unreadable or inconsistent input")
    groups, length, overwritten, seeds, seed_bytes = row["coverage"]
    require(payload == kept + sum(row["skipped"]) and kept == length + overwritten + sum(row["rejected"]),
            "admission or publication partition")
    require(groups == seeds + sum(m[0] for m in row["matched"])
            and length == seed_bytes + sum(m[1] for m in row["matched"]), "seed partition")
    for matched, plans, sizes in zip(row["matched"], row["plans"], row["sizes"]):
        comparisons, size, equal, same, unlocked, same_open = matched
        single, one, bounded, copies, dirty, islands = plans
        require(equal + one == comparisons and same_open <= min(same, unlocked) and unlocked <= size
                and dirty <= bounded <= single <= size - same
                and one <= copies <= min(islands, one * 8)
                and sum(sizes[::2]) == size and sum(sizes[1::2]) == bounded
                and all(a >= b for a, b in zip(sizes[::2], sizes[1::2])), "changed-range accounting")
    return row


def summarize(rows):
    require(rows and all(row["limits"] == rows[0]["limits"] for row in rows), "missing or incompatible windows")
    totals = Counter()
    channels = [Counter() for _ in range(3)]
    for row in rows:
        totals.update(frames=row["frames"], input=row["input"][1], skipped=sum(row["skipped"]),
                      rejected=sum(row["rejected"]), final=row["coverage"][1], overwritten=row["coverage"][2],
                      seed=row["coverage"][4], guarded_pair_risks=row["batches"][2], all_pair_risks=row["batches"][3])
        for counts, m, p in zip(channels, row["matched"], row["plans"]):
            counts.update(groups=m[0], compared=m[1], identical=m[3], open_bytes=m[4], single=p[0],
                          bounded=p[2], bounded_copies=p[3], dirty=p[4], avoided_upper=m[1] - p[2])
    return dict(windows=len(rows), limits=rows[0]["limits"], totals=totals, channels=channels,
                scope="Projection for completed log windows only. All channels need writer exclusion before reuse.")


def analyze(root):
    require(not (root / "INVALID.txt").exists() and (root / "discovery.json").is_file(), "unaccepted capture")
    lines = (root / "launcher.log").read_text(encoding="utf-8-sig").splitlines()
    first, last = check_route(lines, (root / "input.txt").read_text(encoding="utf-8-sig"))
    check_mouse_activity(lines)
    # The first report after the route begins includes pre-route work.
    rows = [decode(s) for s in lines if MARK in s and first <= stamp(s.split()[0]) <= last]
    return summarize(rows[1:])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    print(json.dumps(analyze(parser.parse_args().run), indent=2))
