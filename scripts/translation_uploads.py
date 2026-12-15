"""Align heap announcements, paired sharded plans and issued copies to full route windows."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_route import measure, plays, timestamp


PLAN = re.compile(r"batches=(\d+) original=(\d+) selected=(\d+) original_bytes=(\d+) selected_bytes=(\d+)$")
# The logging order follows heapfeed::Event, including the layer's own writes.
EVENTS = ("write_back", "flip", "transient_release", "transient_kick", "transient_retired",
          "material", "record_pool", "instance_lists", "layer")
ANNOUNCEMENT = re.compile(
    r"frames=(\d+) counts=\[([\d, ]+)\] bytes=\[([\d, ]+)\] refused=(\d+) dropped=(\d+) faults=(\d+)$"
)
QUEUE = re.compile(
    r"frames=(\d+) lists=(\d+) signals=(\d+) dependencies=(\d+) waits=(\d+) "
    r"copies=\[(\d+), (\d+), (\d+), (\d+)\] bytes=\[(\d+), (\d+), (\d+), (\d+)\]$"
)
PLAN_KEYS = ("batches", "original", "selected", "original_bytes", "selected_bytes")
QUEUE_KEYS = ("frames", "lists", "signals", "dependencies", "waits",
              "heap_copies", "object_copies", "taken_copies", "pieces_copies",
              "heap_bytes", "object_bytes", "taken_bytes", "pieces_bytes")


def announcements(lines, end, frames):
    if len(lines) != 1:
        raise ValueError("missing or duplicate heap announcement report")
    stamp = timestamp(lines[0])
    report = ANNOUNCEMENT.search(lines[0].rstrip())
    if not stamp or not 0 <= (end - stamp).total_seconds() < .25:
        raise ValueError("unmatched heap announcement report")
    if not report or int(report[1]) != frames:
        raise ValueError("malformed heap announcement report or frame count mismatch")
    result = {}
    for unit, text in (("count", report[2]), ("bytes", report[3])):
        values = json.loads(f"[{text}]")
        if len(values) != len(EVENTS):
            raise ValueError("unexpected number of heap announcement events")
        result.update({f"announced_{event}_{unit}": n for event, n in zip(EVENTS, values)})
        result[f"announced_{unit}"] = sum(values)
    result.update(announcement_refused=int(report[4]), announcement_dropped=int(report[5]),
                  announcement_faults=int(report[6]))
    return result


def collect(lines, first, last, require_plans, require_announcements=False):
    previous = plan = None
    pending = []
    counts = Counter()
    rows = []
    for line in lines:
        if "large sharded plans:" in line:
            parsed = PLAN.search(line.rstrip())
            if not parsed or plan is not None:
                raise ValueError("missing fields or duplicate plan record")
            plan = timestamp(line), dict(zip(PLAN_KEYS, map(int, parsed.groups())))
        elif require_announcements and "heap announcement totals" in line:
            pending.append(line)
        elif "copy queue totals in heap" in line:
            end = timestamp(line)
            parsed = QUEUE.search(line.rstrip())
            if not parsed or not end or (previous and end <= previous):
                raise ValueError("malformed or unordered copy report")
            q = dict(zip(QUEUE_KEYS, map(int, parsed.groups())))
            if q["frames"] == 0 or q["waits"] > q["dependencies"]:
                raise ValueError("invalid frame or wait count")
            if previous and previous >= first and end <= last:
                if (end - previous).total_seconds() >= 2:
                    raise ValueError("missing or stalled copy window")
                if require_plans and not plan:
                    raise ValueError("missing paired plan evidence")
                if plan:
                    if not plan[0] or not 0 <= (end - plan[0]).total_seconds() < .25:
                        raise ValueError("unmatched paired plan")
                    q.update(plan[1])
                if require_announcements:
                    q.update(announcements(pending, end, q["frames"]))
                counts.update(q)
                rows.append(dict(begin=previous.isoformat(), end=end.isoformat(), **q))
            plan = None
            pending.clear()
            if end >= last:
                break
            if previous is None and end > first:
                raise ValueError("no copy report before route")
            previous = end
    else:
        raise ValueError("no copy report after route")
    if not rows:
        raise ValueError("no complete copy window")
    averages = {k: v / counts["frames"] for k, v in counts.items() if k != "frames"}
    result = dict(total=dict(counts), per_frame=averages, windows=rows)
    if require_plans:
        if not counts["original"] or not counts["original_bytes"]:
            raise ValueError("missing reference work")
        result.update(block_change_pct=100 * (counts["selected"] / counts["original"] - 1),
                      gap_byte_change_pct=100 * (counts["selected_bytes"] / counts["original_bytes"] - 1))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("--paired", action="store_true", help="require paired plan counts in each complete window")
    parser.add_argument("--announcements", action="store_true",
                        help="require and aggregate heap event counts and bytes in each complete window")
    args = parser.parse_args()
    try:
        lines = (args.run / "launcher.log").read_text(encoding="utf-8-sig", errors="replace").splitlines()
        play, = plays(lines)
        route = measure(play)
        data = collect(lines, play.marks[0][0], play.marks[-1][0], args.paired, args.announcements)
        print(json.dumps(dict(route=route, **data), indent=2))
    except (ValueError, OSError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
