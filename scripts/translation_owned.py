"""Pair pre-planning snapshots with emitted Object and Taken copies in full route windows."""

import argparse
from collections import Counter
from datetime import datetime
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_route import measure, plays, timestamp
from translation_uploads import collect as collect_uploads


STAMP = "owned staging totals before copy planning"
REPORT = re.compile(
    r"frames=(\d+) object=(\[[\d, ]+\]) object_sizes=(\[[\d, ]+\]) "
    r"taken=(\[[\d, ]+\]) taken_sizes=(\[[\d, ]+\]) object_sources=(\[[\d, ]+\])$"
)
COUNTS = ("first_count", "first_bytes", "update_count", "update_bytes", "padding_bytes",
          "dedicated_count", "dedicated_bytes", "snapshot_ns")
SIZES = ("le64k_bytes", "gt64k_le256k_bytes", "gt256k_le1m_bytes", "gt1m_bytes")
SOURCES = ("first_count", "first_bytes", "update_count", "update_bytes", "submit_count", "submit_bytes")


def parse(line, window):
    match = REPORT.search(line.rstrip())
    if not match or int(match[1]) != window["frames"]:
        raise ValueError("malformed owned report or frame count mismatch")
    result = {"frames": window["frames"]}
    for kind, i in (("object", 2), ("taken", 4)):
        values, sizes = json.loads(match[i]), json.loads(match[i + 1])
        if len(values) != len(COUNTS) or len(sizes) != len(SIZES):
            raise ValueError("unexpected owned counter count")
        payload = values[1] + values[3]
        if sum(sizes) != payload or values[5] > values[0] + values[2] or values[6] > payload:
            raise ValueError("inconsistent owned payload or dedicated counts")
        result.update({f"{kind}_{key}": n for key, n in zip(COUNTS + SIZES, values + sizes)})
        result[f"{kind}_staged_bytes"] = payload + values[4]
        result[f"{kind}_emitted_bytes"] = window[f"{kind}_bytes"]
        result[f"{kind}_emitted_copies"] = window[f"{kind}_copies"]
    sources = json.loads(match[6])
    if len(sources) != len(SOURCES):
        raise ValueError("unexpected object source count")
    result.update({f"object_source_{k}": n for k, n in zip(SOURCES, sources)})
    return result


def collect(lines, first, last):
    queue = collect_uploads(lines, first, last, False)
    expected = {datetime.fromisoformat(w["end"]): w for w in queue["windows"]}
    pending, rows = [], []
    counts = Counter()
    for line in lines:
        if STAMP in line:
            pending.append(line)
        elif "copy queue totals in heap" in line:
            end = timestamp(line)
            window = expected.pop(end, None)
            if window:
                if len(pending) != 1:
                    raise ValueError("missing or duplicate owned report")
                stamp = timestamp(pending[0])
                if not stamp or not 0 <= (end - stamp).total_seconds() < .25:
                    raise ValueError("unmatched owned report")
                metrics = parse(pending[0], window)
                rows.append(dict(begin=window["begin"], end=window["end"], **metrics))
                counts.update(metrics)
                if not expected:
                    break
            pending.clear()
    if expected:
        raise ValueError("incomplete owned report coverage")
    averages = {k: value / counts["frames"] for k, value in counts.items() if k != "frames"}
    return dict(total=dict(counts), per_frame=averages, windows=rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    args = parser.parse_args()
    try:
        lines = (args.run / "launcher.log").read_text(encoding="utf-8-sig", errors="replace").splitlines()
        play, = plays(lines)
        route = measure(play)
        data = collect(lines, play.marks[0][0], play.marks[-1][0])
        print(json.dumps(dict(route=route, **data), indent=2))
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
