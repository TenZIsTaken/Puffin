"""Compare fixed-save driving profiles, printing aggregate pipeline statistics only."""
import argparse
from bisect import bisect_right
import math
from pathlib import Path
import re
import statistics

import memory


FIRST = re.compile(r'pipeline: first use timing .*?source="(\w+)".*? ready=(true|false) '
                   r'lead_us=(\d+) wait_us=(\d+) make_us=(\d+) available=(true|false)')
HOST = re.compile(r'pipeline: host creation .*? us=(\d+)')
SPEED = re.compile(r'Mac title streaming speed speed=([\d.]+).*?at_speed=(true|false) cinematic=(true|false)')
KEY = re.compile(r' key=([0-9a-f]{32}) quad=false compute=false ')
THRESHOLD = re.compile(r' threshold=([\d.]+) demotion_enabled=true ')


def speed_windows(samples, intervals):
    """Group by the last speed reported before the frame started.

    Ignore stale samples. A long stall can change the next speed reading,
    so using the speed at the end of that stall would bias attribution.
    """
    samples = sorted(samples, key=lambda sample: sample[0])
    times = [t for t, _ in samples]
    groups = [[], [], [], []]
    for end, dt, wait in intervals:
        begin = end - dt / 1000
        idx = bisect_right(times, begin) - 1
        if idx < 0 or begin - times[idx] > 1.5:
            continue
        speed = samples[idx][1]
        threshold = THRESHOLD.search(speed[0])
        if speed[3] == "true" or not threshold or float(threshold[1]) <= 0:
            continue
        ratio = float(speed[1]) / float(threshold[1])
        bucket = 3 if ratio >= 1 else 2 if ratio >= 0.5 else 1 if ratio >= 0.05 else 0
        groups[bucket].append((dt, wait))
    result = []
    for name, rows in zip(("<5%", "5 to <50%", "50 to <100%", ">=100%"), groups):
        slow = [wait for dt, wait in rows if dt > 100]
        result.append(f"After {name} of streaming threshold, frames {len(rows)}, "
                      f"{sum(dt for dt, _ in rows) / 1000:.2f} s, {len(slow)} over 100 ms "
                      f"({sum(wait > 10 for wait in slow)} with >10 ms PSO wait)")
    return result


def shared_waits(runs):
    """Same base identities in every trace. A missing record does not count as a hit."""
    keys = set.intersection(*(set(run) for run in runs))
    if not keys:
        return "No matching base first-use records. Enable LARP_PSO_HINT_TRACE=1."
    rows = [f"{len(keys)} common first-use graphics records"]
    for i, run in enumerate(runs, 1):
        waits = [int(run[k][4]) / 1000 for k in keys]
        makes = [int(run[k][5]) / 1000 for k in keys]
        rows.append(f"Run {i}  first-caller wait sum {sum(waits):.1f} ms, "
                    f"median {statistics.median(waits):.2f} ms, creation sum {sum(makes):.1f} ms")
    return "\n  ".join(rows)


def metalfx_pacing(lines, start, seconds):
    """Use only complete meter intervals in the driving window, never crossing a load boundary."""
    elapsed = 0
    totals = dict(game_frames=0, real_presents=0, generated_presents=0, evaluation_failures=0,
                  warmup_frames=0, present_errors=0, no_inputs=0, no_camera=0)
    for line in lines:
        if "MetalFX frame pacing " not in line or len(line) < 27 or line[10] != "T" or line[26] != "Z":
            continue
        end = memory.timestamp(line)
        values = dict(re.findall(r"(\w+)=([\d.]+)", line))
        if not all(name in values for name in (*totals, "seconds")):
            continue
        duration = float(values["seconds"])
        if duration <= 0 or end - duration < start or end > start + seconds:
            continue
        elapsed += duration
        for name in totals:
            totals[name] += int(values[name])
    if not elapsed:
        return None
    a, b = totals['real_presents'], totals['generated_presents']
    return (f"MetalFX over {elapsed:.2f} s: {totals['game_frames']/elapsed:.2f} rendered FPS, "
            f"{a} real + {b} generated = {(a+b)/elapsed:.2f} successful presents/s, "
            f"{totals['evaluation_failures']} evaluation errors, {totals['present_errors']} presentation errors, "
            f"{totals['warmup_frames']} warm-up, {totals['no_inputs']} missing inputs, {totals['no_camera']} missing camera")


def analyze(lines, seconds, matched=None, *, require_presents=False, require_generation=False):
    start, frames, _, _, _ = memory.window(lines, "drive", seconds)
    duration = sum(dt for dt, _, _ in frames)
    if not frames or duration < 0.95 * seconds * 1000:
        raise ValueError("Incomplete frame coverage. Enable PUFFIN_PROFILE_MEMORY=1 and use a longer run.")
    slow = [dt for dt, wait, _ in frames if dt > 100 and wait > 10]
    tail = [dt for dt, wait, _ in frames if dt > 100 and wait <= 10]
    first, host, speed, intervals, presented = [], [], [], [], []
    hits = 0
    for line in lines:
        if len(line) < 27 or line[10] != "T" or line[26] != "Z":
            continue
        at = memory.timestamp(line)
        if not start <= at <= start + seconds:
            continue
        if "Mac swap chain present generated=" in line:
            presented.append((at, "generated=true" in line))
        if "first draw used a predicted pipeline" in line:
            hits += 1
        if match := FIRST.search(line):
            first.append(match)
            if matched is not None and match[6] == "true" and (key := KEY.search(line)):
                matched[key[1]] = match
        if match := HOST.search(line):
            host.append(int(match[1]))
        if match := SPEED.search(line):
            speed.append((at, match))
        if match := memory.DELTA.search(line):
            dt = float(match[1])
            if at - dt / 1000 >= start:
                intervals.append((at, dt, float(match[2])))

    # Wait timers can overlap across workers. Keep whole-frame durations,
    # worker totals, and wall time in host API calls separate.
    dt = sorted(frame[0] for frame in frames)
    result = [
        f"{len(dt)} frames, {1000 * len(dt) / duration:.2f} FPS, "
        f"p99/max {dt[math.ceil(.99 * len(dt)) - 1]:.1f}/{dt[-1]:.1f} ms",
        f"Over 100 ms with >10 ms PSO wait: {len(slow)} ({sum(slow):.1f} ms of frames), "
        f"other: {len(tail)} ({sum(tail):.1f} ms of frames)",
        f"PSO worker wait sum {sum(row[1] for row in frames):.1f} ms, prediction hits {hits}",
    ]
    if pacing := metalfx_pacing(lines, start, seconds):
        result.append(pacing)
    generated = sum(flag for _, flag in presented)
    if (require_presents or require_generation) and len(presented) == generated:
        raise ValueError("No successful real presents during this drive. Exclude this run.")
    if require_generation and not generated:
        raise ValueError("No successful generated presents during this drive. Exclude this run.")
    if len(presented) > 1:
        presented.sort()
        gaps = sorted((b[0] - a[0]) * 1000 for a, b in zip(presented, presented[1:]))
        values = "/".join(f"{gaps[math.ceil(q * len(gaps)) - 1]:.1f}" for q in (0.5, 0.95, 0.99, 1))
        result.append(f"Swap chain over {seconds} s: {len(presented) - generated} real + {generated} generated, "
                      f"{len(presented)/seconds:.2f} presents/s, p50/p95/p99/max gaps {values} ms, "
                      f"{sum(d > 100 for d in gaps)} over 100 ms, {sum(d < 5 for d in gaps)} under 5 ms")
    for source in sorted({m[1] for m in first}):
        group = [m for m in first if m[1] == source]
        ready = sum(m[2] == "true" and m[6] == "true" for m in group)
        lead = statistics.median(int(m[3]) for m in group)
        result.append(f"{source} first uses {len(group)}, ready {ready}, median lead {lead / 1000:.2f} ms, "
                      f"first-caller wait sum {sum(int(m[4]) for m in group) / 1000:.1f} ms")
    if host:
        result.append(f"Host creations >=1 ms: {len(host)}, sum {sum(host) / 1000:.1f} ms, "
                      f"longest {max(host) / 1000:.1f} ms")
    if speed:
        values = [float(m[1]) for _, m in speed]
        result.append(f"Streaming speed median/max {statistics.median(values):.1f}/{max(values):.1f}, "
                      f"{sum(m[2] == 'true' for _, m in speed)}/{len(speed)} samples eligible for demotion, "
                      f"{sum(m[3] == 'true' for _, m in speed)} cinematic")
        result.extend(speed_windows(speed, intervals))
    return "\n  ".join(result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seconds", type=int, default=60)
    parser.add_argument("logs", nargs="+", type=Path)
    args = parser.parse_args()
    if args.seconds < 5:
        parser.error("Use at least five seconds.")
    runs = []
    for n, log in enumerate(args.logs, 1):
        try:
            runs.append({})
            print(f"Run {n}  {analyze(log.read_text(errors='replace').splitlines(), args.seconds, runs[-1])}")
        except (OSError, ValueError) as exc:
            parser.error(f"Run {n}  {exc}")
    if len(runs) > 1:
        print(shared_waits(runs))
