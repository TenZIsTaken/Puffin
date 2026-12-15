"""Compare paired D3D12 graphics root recordings for a single capture and binary."""

import argparse
import csv
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from table_stats import ORDERS, summarize


HEADER = "trace,binary,skip,first,draws,params,words,calls,repeats,phase,block,position,arm,implementation,ns,cycles".split(",")


def number(value):
    if not re.fullmatch(r"\d{1,20}", value) or int(value) >= 2**64:
        raise ValueError("invalid unsigned counter")
    return int(value)


def parse(rows):
    if len(rows) != 97 or rows[0] != HEADER or any(len(row) != len(HEADER) for row in rows):
        raise ValueError("expected a complete graphics recording report")
    identity = rows[1][:9]
    if not all(re.fullmatch(r"[0-9a-f]{64}", h) for h in identity[:2]):
        raise ValueError("missing input or binary digest")
    skip, first, draws, params, words, calls, repeats = map(number, identity[2:])
    if (first < skip or draws != 32 or repeats != 48 or not 3 <= params <= words <= 62
            or not params <= calls <= params * draws):
        raise ValueError("invalid graphics workload dimensions")
    phases = {phase: {"wall_ns": [], "thread_cycles": []} for phase in ("aa", "ab")}
    for i, row in enumerate(rows[1:]):
        block, position = divmod(i, 8)
        phase, position = ("AA" if position < 4 else "AB"), position % 4
        arm = ORDERS[block % 2][position]
        implementation = "puffin" if phase == "AB" and arm == "B" else "native"
        if row[:14] != identity + [phase, str(block), str(position), arm, implementation]:
            raise ValueError("inconsistent metadata, pairing order or implementation")
        for field, value in zip(("wall_ns", "thread_cycles"), row[-2:]):
            if not number(value):
                raise ValueError("zero duration")
            phases[phase.lower()][field].append(int(value))
    return dict(identity=identity, calls_per_batch=draws * repeats, **phases)


def analyze(runs):
    if not runs or any(r["identity"] != runs[0]["identity"] for r in runs):
        raise ValueError("expected one trace and binary")
    if len({tuple(r["ab"]["wall_ns"]) for r in runs}) != len(runs):
        raise ValueError("duplicate recording report")
    return dict(
        scope="One graphics binding sequence. Per-call units are per resolved bind and point draw.",
        native="Independent fixed root slots",
        puffin="Production Sent with replay support",
        metadata=dict(zip(HEADER[:9], runs[0]["identity"])),
        processes=len(runs),
        wall_ns=summarize(runs, "wall_ns"),
        thread_cycles=summarize(runs, "thread_cycles"),
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reports", nargs="+", type=Path)
    args = parser.parse_args()
    try:
        runs = []
        for path in args.reports:
            with path.open(newline="", encoding="utf-8") as report:
                runs.append(parse(list(csv.reader(report))))
        print(json.dumps(analyze(runs), indent=2))
    except (OSError, ValueError, csv.Error) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
