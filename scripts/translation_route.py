"""Compare Puffin plays of scripts/translation_orbit.txt using the six right-stick events."""

import argparse
from collections import deque
from dataclasses import dataclass, field
from datetime import datetime
from pathlib import Path
import re
import sys


STICK_X = (0.58, 0, -0.58, 0, 0.68, 0)
SEGMENTS = ("Pan 1", "Hold 1", "Pan 2", "Hold 2", "Pan 3")
MARK = re.compile(r"input script: frame (\d+), [\d.]+ s: stick r (-?\d+(?:\.\d+)?) (-?\d+(?:\.\d+)?)\s*$")
ANCHOR = re.compile(r"input script: right stick anchor frame=(\d+) present=(\d+)\s*$")
WINDOW = re.compile(r"present interval sequence end=(\d+) dropped=(\d+) indirect=(\d+) us=\[([\d, ]*)\]\s*$")


def timestamp(line):
    # The elapsed seconds printed by the input script are rounded to tenths.
    match = re.search(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z", line)
    if match:
        try:
            return datetime.fromisoformat(match[0][:-1])
        except ValueError:
            pass


@dataclass
class Play:
    build: str = ""
    marks: list = field(default_factory=list)
    hitches: list = field(default_factory=list)
    budgets: list = field(default_factory=list)
    anchors: list = field(default_factory=list)
    windows: list = field(default_factory=list)


def plays(lines):
    """Keep each launcher play or standalone runtime invocation separate."""
    play = None
    for line in lines:
        end = line.startswith(("[launcher] Play finished", "[launcher] Game stopped"))
        build = "puffin: puffin build" in line
        if end or line.startswith("[launcher] Play ") or (build and play and (play.build or play.marks)):
            if play:
                yield play
            play = None if end else Play()
        if build:
            play = play or Play()
            name = re.search(r'PUFFIN-BUILD-ID:([^;"]+)', line)
            play.build = name[1] if name else "unknown build"
        if "input script: right stick anchor" in line:
            play = play or Play()
            anchor = ANCHOR.search(line)
            play.anchors.append((int(anchor[1]), int(anchor[2])) if anchor else None)
        if "present interval sequence" in line:
            play = play or Play()
            window = WINDOW.search(line)
            if window and (not window[4] or re.fullmatch(r"\d+(?:, \d+)*", window[4])):
                samples = [int(v) for v in window[4].split(", ")] if window[4] else []
                play.windows.append((int(window[1]), int(window[2]), int(window[3]), samples))
            else:
                play.windows.append(None)
        if "input script: frame" in line and "stick r " in line:
            play = play or Play()
            mark = MARK.search(line)
            play.marks.append((timestamp(line), int(mark[1]), float(mark[2]), float(mark[3])) if mark else None)
        if play and "hitch: frame interval" in line:
            dt = re.search(r"\bdt_ms=(\d+(?:\.\d+)?)(?=\s|$)", line)
            when = timestamp(line)
            if dt and when:
                play.hitches.append((when, float(dt[1])))
        if play and "frame budget frames=" in line:
            dropped = re.search(r"\bdropped=(\d+)\b", line)
            # Retain malformed boundaries. Skipping one could make a missing
            # report look like a completely measured window with no drops.
            play.budgets.append((timestamp(line), int(dropped[1]) if dropped else None))
    if play:
        yield play


def present_stats(play):
    """Intervals ending after the first input poll through the last, in return order."""
    if len(play.anchors) != len(play.marks) or any(
        not anchor or anchor[0] != mark[1] for anchor, mark in zip(play.anchors, play.marks)
    ):
        raise ValueError("missing or mismatched present anchors")
    ids = [anchor[1] for anchor in play.anchors]
    if ids[0] < 1 or any(a >= b for a, b in zip(ids, ids[1:])):
        raise ValueError("non-increasing present anchors")
    first, last = ids[0], ids[-1]
    previous = None
    intervals = []
    dropped = indirect = 0
    for window in play.windows:
        if not window:
            raise ValueError("malformed present interval sequence")
        end, lost, skipped, samples = window
        start = end - len(samples)
        if start < 1 or (previous is not None and (start != previous or end <= previous)):
            raise ValueError("gap or overlap in present interval sequences")
        previous = end
        if first < end and start < last:
            intervals.extend(samples[max(0, first - start):last - start])
            dropped += lost
            indirect += skipped
    if len(intervals) != last - first or any(not 0 < t < 2**32 - 1 for t in intervals):
        raise ValueError("incomplete or invalid present interval coverage")
    ordered = sorted(intervals)
    result = {
        "Present intervals": len(intervals),
        "Present FPS": round(len(intervals) * 1e6 / sum(intervals), 3),
        "Covered drops": dropped,
        "Covered indirect skips": indirect,
    }
    for p in (50, 95, 99):
        result[f"Present p{p} (ms)"] = ordered[(p * len(ordered) - 1) // 100] / 1000
    for label, a, b in zip(SEGMENTS, ids, ids[1:]):
        segment = intervals[a - first:b - first]
        result[f"{label} present FPS"] = round(len(segment) * 1e6 / sum(segment), 3)
    return result


def measure(play):
    marks = play.marks
    if len(marks) != 6:
        reason = "incomplete" if len(marks) < 6 else "ambiguous or repeated"
        raise ValueError(f"{reason} route ({len(marks)} right-stick events, expected 6)")
    if any(not mark or not mark[0] for mark in marks):
        raise ValueError("malformed marker or missing UTC timestamp")
    if any((m[2], m[3]) != (x, 0) for m, x in zip(marks, STICK_X)):
        raise ValueError("stick sequence differs from translation_orbit.txt")
    first, last = marks[0], marks[-1]
    frames = last[1] - first[1]
    seconds = (last[0] - first[0]).total_seconds()
    stats = {"First frame": first[1], "Last frame": last[1], "Frames begun": frames, "Seconds": seconds}
    for label, a, b in zip(SEGMENTS, marks, marks[1:]):
        duration = (b[0] - a[0]).total_seconds()
        if duration <= 0 or b[1] <= a[1]:
            raise ValueError("timestamps and frame IDs must increase")
        stats[label + " FPS"] = round((b[1] - a[1]) / duration, 2)
    stats["Route FPS"] = round(frames / seconds, 2)
    if play.windows or play.anchors:
        stats.update(present_stats(play))
    # Each report describes the interval since its predecessor. A report
    # straddling a marker can include loading or play outside the route.
    # Only report totals when both markers are bracketed by measurements.
    inside = edge = 0
    previous = None
    for when, dropped in play.budgets:
        if when is None or (previous and when <= previous):
            break
        if when > first[0]:
            if previous is None or dropped is None:
                break
            if previous < first[0] or when > last[0]:
                edge += dropped
            else:
                inside += dropped
            if when >= last[0]:
                stats["Drops in full windows"] = inside
                stats["Drops at boundaries"] = edge
                break
        previous = when
    # A hitch is logged at the end of its interval. It has no frame ID.
    samples = [ms for when, ms in play.hitches if first[0] < when <= last[0]]
    stats["Logged hitches"] = len(samples)
    if samples:
        for limit in (33.33, 40, 50, 65, 100):
            stats[f"Logged > {limit} ms"] = sum(ms > limit for ms in samples)
        samples.sort(reverse=True)
        stats["Longest logged (ms)"] = samples[0]
        # Under a fixed hitch threshold, unlogged intervals are shorter
        # than every logged interval. Only estimate a nearest-rank percentile
        # if its rank in the entire route lies inside the observed tail.
        if len(samples) <= frames:
            for p in (95, 99):
                index = (100 - p) * frames // 100
                if index < len(samples):
                    stats[f"Est. p{p} interval (ms)"] = samples[index]
        stats["Logged excess (s)"] = round(sum(max(0, ms - 1000 / 30) for ms in samples) / 1000, 3)
    return stats


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", nargs="+", type=Path, help="launcher.log files or their directories")
    parser.add_argument("--last", type=int, help="consider only the last N plays of each log")
    args = parser.parse_args(argv)
    if args.last is not None and args.last < 1:
        parser.error("--last must be positive")
    columns = []
    failed = False
    for path in args.logs:
        if path.is_dir():
            path /= "launcher.log"
        selected = deque(maxlen=args.last)
        try:
            with path.open(encoding="utf-8-sig", errors="replace") as lines:
                for n, play in enumerate(plays(lines), 1):
                    try:
                        result = measure(play)
                    except ValueError as exc:
                        result = str(exc)
                    selected.append((n, play.build or "unknown build", result))
        except OSError as exc:
            print(exc, file=sys.stderr)
            failed = True
            continue
        if not selected:
            print(f"{path} has no Puffin plays or route markers", file=sys.stderr)
        before = len(columns)
        for n, build, result in selected:
            name = f"{path} (play {n}, {build})"
            if isinstance(result, str):
                print(f"Skipping {name} due to {result}", file=sys.stderr)
            else:
                columns.append(result)
                print(f"[{len(columns)}] {name}")
        failed |= len(columns) == before
    if columns:
        print(f"{'Metric':22}" + "".join(f"{i:>14}" for i in range(1, len(columns) + 1)))
        for key in dict.fromkeys(k for col in columns for k in col):
            print(f"{key:22}" + "".join(f"{col.get(key, '-'):>14}" for col in columns))
        print("Compare the same save and settings. The full route takes about 110 seconds.")
        if any("Present intervals" in col for col in columns):
            print("Present metrics use all return intervals in microseconds, nearest-rank percentiles.")
            print("Covered losses include entire reporting windows crossing either boundary.")
        if any("Drops in full windows" in col for col in columns):
            print("Boundary windows include time outside the route. Missing drop counts indicate incomplete coverage.")
        print("Hitch counts use rounded log entries after the first marker through the last.")
        print("Excess sums only the part of each logged interval above 1/30 second.")
        print("Estimated percentiles assume complete hitch logging at one threshold and a visible tail.")
        print("Use LARP_HITCH_MS=33 for comparisons. Higher thresholds or disabled logging can hide slow frames.")
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
