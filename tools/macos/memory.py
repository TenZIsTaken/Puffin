"""Compare memory traces from PUFFIN_PROFILE_MEMORY=1. Only print aggregate metrics."""
import argparse
import csv
from datetime import datetime, timezone
import math
from pathlib import Path
import re
import statistics

MIB = 1 << 20
DELTA = re.compile(r"hitch: frame interval .*?dt_ms=([\d.]+).*?pso_wait_ms=([\d.]+).*?draws=(\d+)")
CARD = re.compile(r"card's own memory in use (\d+)")
DETAIL = re.compile(r"streaming pressure: .*? level (\d+) of")
MOTION = re.compile(r"Mac camera motion distance=([\d.]+) seconds=([\d.]+)")
DRIVER = "active pad sources seat=Driver"
FOOT = "active pad sources seat=None"
LOCK = "camera-look lock state changed locked="


def timestamp(line):
    return datetime.fromisoformat(line[:26]).replace(tzinfo=timezone.utc).timestamp()


def window(lines, scene, seconds):
    # Ignore the transient camera unlock on loading screens. Wait for the
    # first input layout before treating a free camera as gameplay.
    start = None
    ready = False
    level = 0
    frames, card, levels, motion = [], [], [], []
    for line in lines:
        if len(line) < 27 or line[10] != "T" or line[26] != "Z":
            continue
        at = timestamp(line)
        if start is not None and at > start + seconds:
            return start, frames, card, levels, motion
        if start is None:
            if FOOT in line:
                ready = True
            if (scene == "drive" and DRIVER in line) or (
                    scene == "world" and ready and LOCK + "false" in line):
                start = at
        elif (LOCK + "true" in line or "input script: stopped" in line or
              (FOOT if scene == "drive" else DRIVER) in line):
            raise ValueError(f"Interrupted {scene} window at {at - start:.1f} s")
        change = DETAIL.search(line)
        if change:
            level = int(change[1])
        if start is None:
            continue
        sample = CARD.search(line)
        if sample:
            card.append(int(sample[1]))
        move = MOTION.search(line)
        if move and 0 < float(move[2]) <= at - start:
            motion.append((float(move[1]), float(move[2])))
        frame = DELTA.search(line)
        if frame and at - float(frame[1]) / 1000 >= start:
            frames.append((float(frame[1]), float(frame[2]), int(frame[3])))
            levels.append(level)
    raise ValueError(f"No complete {seconds} s {scene} window")


def compare(path, scene, seconds):
    with path.open(encoding="utf-8", errors="replace") as log:
        start, frames, card, levels, motion = window(log, scene, seconds)
    with path.with_suffix(".csv").open() as samples:
        rows = list(csv.DictReader(samples))
    near = [r for r in rows if start <= float(r["unix_s"]) <= start + seconds]
    stamps = [float(r["unix_s"]) for r in near]
    if (len(stamps) < 2 or stamps[-1] - stamps[0] < seconds - 3
            or any(not 0 < b - a <= 2.5 for a, b in zip(stamps, stamps[1:]))
            or not seconds * 950 <= sum(f[0] for f in frames) <= seconds * 1050):
        raise ValueError("Incomplete samples. Use PUFFIN_PROFILE_MEMORY=1 for the entire run.")
    def span(name):
        return int(near[-1][name]) - int(near[0][name])
    def mib(r, name):
        return int(r[name]) / MIB
    pages = int(near[0]["page_size"]) / MIB
    times = sorted(f[0] for f in frames)
    count = len(times)
    def percentile(p):
        return times[math.ceil(count * p / 100) - 1]
    slow = sum(dt > 100 for dt in times)
    waits = sum(dt > 100 and wait > 10 for dt, wait, _ in frames)
    footprint = [mib(r, "footprint") for r in near]
    growth = mib(near[-1], "swap_used") - mib(rows[0], "swap_used")
    travel = ""
    if motion:
        travel = (f"\n  Camera displacement {sum(d for d, _ in motion):.1f} units over "
                  f"{sum(t for _, t in motion):.1f} s, fastest sample "
                  f"{max(d/t for d, t in motion):.1f} units/s")
    return (
        f"{count} intervals, {count * 1000 / sum(times):.2f} FPS, "
        f"p50/p95/p99/max {percentile(50):.1f}/{percentile(95):.1f}/{percentile(99):.1f}/{times[-1]:.1f} ms, "
        f"{slow} over 100 ms ({waits} with >10 ms pipeline wait), {statistics.mean(f[2] for f in frames):.0f} draws/frame\n"
        f"  Footprint mean/max {statistics.mean(footprint):.0f}/{max(footprint):.0f} MiB, "
        f"peak since launch {mib(near[-1], 'peak'):.0f} MiB. "
        f"System swap from launch {growth:+.0f} MiB, window in/out {span('swapins') * pages:.0f}/"
        f"{span('swapouts') * pages:.0f} MiB, {span('decompressions')} decompressions\n"
        f"  DXGI samples (MiB) {card}, frames at pressure level 2 or higher "
        f"{100 * sum(level >= 2 for level in levels) / count:.1f}%{travel}"
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scene", choices=["world", "drive"], default="drive")
    parser.add_argument("--seconds", type=int, default=60)
    parser.add_argument("logs", nargs="+", type=Path)
    args = parser.parse_args()
    if args.seconds < 5:
        parser.error("Use at least five seconds.")
    for n, log in enumerate(args.logs, 1):
        try:
            print(f"Run {n}  {compare(log, args.scene, args.seconds)}")
        except (OSError, ValueError, KeyError, csv.Error) as exc:
            parser.error(f"Run {n}  {exc}")
