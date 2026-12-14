"""Compare the first uninterrupted drive in private play logs. Print only frame statistics."""
import argparse
from datetime import datetime, timedelta
from pathlib import Path
import re


REPORT = re.compile(r"times between presents over (\d+) frames: .*?longest ([\d.]+).*?total interval (\d+) us")
HITCH = re.compile(r"hitch: frame interval .*?dt_ms=([\d.]+) .*?pso_wait_ms=([\d.]+)")


def sample(lines, limit=12):
    start = None
    reports = frames = micros = slow = waiting = hits = 0
    worst = 0.0
    pending = []
    for line in lines:
        if len(line) < 27 or line[10] != "T" or line[26] != "Z":
            continue
        if start is None:
            if "active pad sources seat=Driver" in line:
                start = datetime.fromisoformat(line[:26])
            continue
        if "camera-look lock state changed locked=true" in line or "active pad sources seat=None" in line:
            break
        hitch = HITCH.search(line)
        if hitch and float(hitch[1]) > 100:
            pending.append((datetime.fromisoformat(line[:26]), 1, int(float(hitch[2]) > 10), 0))
        elif "Mac preload: first draw" in line:
            pending.append((datetime.fromisoformat(line[:26]), 0, 0, 1))
        report = REPORT.search(line)
        if not report:
            continue
        duration = int(report[3])
        left = datetime.fromisoformat(line[:26]) - timedelta(microseconds=duration)
        if left < start or duration == 0:
            pending.clear()
            continue
        for time, count, waited, used in pending:
            if reports or time >= left:
                slow += count
                waiting += waited
                hits += used
        pending.clear()
        reports += 1
        frames += int(report[1])
        worst = max(worst, float(report[2]))
        micros += duration
        if reports == limit:
            break
    if not reports:
        return "No complete driving interval."
    return (f"{reports}/{limit} reports, {frames} frames over {micros / 1e6:.2f} s, "
            f"{frames * 1e6 / micros:.2f} FPS, longest {worst:.1f} ms, {slow} over 100 ms, "
            f"{waiting} of those with pipeline waits over 10 ms, "
            f"{hits} prediction{'s' if hits != 1 else ''} used")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", nargs="+", type=Path)
    for i, path in enumerate(parser.parse_args().logs, 1):
        with path.open(encoding="utf-8", errors="replace") as log:
            print(f"Run {i}  {sample(log)}")
