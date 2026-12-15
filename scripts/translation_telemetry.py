"""Align one-second NVIDIA and process samples to a single six-marker gameplay log."""

import argparse
import csv
from datetime import datetime, timedelta, timezone
import json
from math import isfinite
from pathlib import Path
import statistics
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_route import SEGMENTS, measure, plays


GPU = {
    "power.draw [W]": "power_w",
    "power.limit [W]": "power_limit_w",
    "temperature.gpu": "temperature_c",
    "utilization.gpu [%]": "gpu_active_pct",
    "utilization.memory [%]": "memory_active_pct",
    "clocks.current.graphics [MHz]": "graphics_mhz",
    "clocks.current.memory [MHz]": "memory_mhz",
    "memory.used [MiB]": "device_used_mib",
}
EVENTS = ("sw_power_cap", "sw_thermal_slowdown", "hw_slowdown")
PROCESS = {key: key for key in ("private_mib", "working_set_mib", "available_ram_mib", "free_commit_mib")}


def samples(path, offset=None):
    clock = None if offset is None else timezone(timedelta(minutes=offset))
    fields = PROCESS if clock is None else GPU
    with path.open(encoding="utf-8-sig", newline="") as stream:
        reader = csv.DictReader(stream, skipinitialspace=True)
        rows = []
        identity = None
        for row in reader:
            if None in row or None in row.values():
                raise ValueError(f"{path} line {reader.line_num} has an incomplete or extra field")
            if clock is None:
                source = row["pid"]
                stamp = datetime.fromisoformat(row["utc"])
                if stamp.tzinfo is None:
                    raise ValueError("missing UTC offset in memory log")
            else:
                source = (row["name"], row["driver_version"])
                stamp = datetime.strptime(row["timestamp"], "%Y/%m/%d %H:%M:%S.%f").replace(tzinfo=clock)
            if identity is not None and identity != source:
                raise ValueError(f"{path} mixes different sources")
            identity = source
            when = stamp.astimezone(timezone.utc).replace(tzinfo=None)
            if rows and when <= rows[-1][0]:
                raise ValueError(f"{path} has non-increasing timestamps")
            values = {}
            for key, name in fields.items():
                value = float(row[key])
                if not isfinite(value) or value < 0 or (name.endswith("_pct") and value > 100):
                    raise ValueError(f"invalid {key} at {stamp}")
                values[name] = value
            if clock is not None:
                for event in EVENTS:
                    status = row["clocks_event_reasons." + event]
                    if status not in ("Active", "Not Active"):
                        raise ValueError(f"unavailable event status for {event} at {stamp}")
                    values[event] = status == "Active"
            rows.append((when, values))
    return identity, rows


def summarize(rows, begin, end):
    """Never interpolate samples. Report cadence and uncovered edges for review."""
    segment = [(t, v) for t, v in rows if begin <= t < end]
    if not segment:
        raise ValueError(f"no samples from {begin} to {end}")
    times = [begin, *(t for t, _ in segment), end]
    gap = max((b - a).total_seconds() for a, b in zip(times, times[1:]))
    result = {"samples": len(segment), "largest_gap_seconds": round(gap, 3)}
    for key in segment[0][1]:
        column = [v[key] for _, v in segment]
        if key in EVENTS:
            result[key + "_samples"] = sum(column)
        else:
            result[key] = {
                "mean": round(statistics.fmean(column), 3),
                "min": min(column),
                "median": statistics.median(column),
                "max": max(column),
            }
    return result


def analyze(root, offset):
    with (root / "launcher.log").open(encoding="utf-8-sig", errors="replace") as log:
        sessions = list(plays(log))
    if len(sessions) != 1:
        raise ValueError("expected exactly one session")
    play = sessions[0]
    metrics = measure(play)
    memory = list(root.glob("memory-*.csv"))
    if len(memory) != 1:
        raise ValueError("expected exactly one memory CSV")
    device, gpu = samples(root / "gpu.csv", offset)
    pid, host = samples(memory[0])
    dates = [mark[0] for mark in play.marks]
    segments = {}
    for label, start, end in [("Route", dates[0], dates[-1]), *zip(SEGMENTS, dates, dates[1:])]:
        segments[label] = {"gpu": summarize(gpu, start, end), "host": summarize(host, start, end)}
    return {"build": play.build, "gpu_driver": device, "pid": pid, "gpu_utc_offset_minutes": offset,
            "route": metrics, "segments": segments}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path, help="folder with launcher.log, gpu.csv and one memory-*.csv")
    parser.add_argument("--gpu-utc-offset-minutes", required=True, type=int,
                        help="local time minus UTC for nvidia-smi during this run")
    args = parser.parse_args()
    try:
        print(json.dumps(analyze(args.run, args.gpu_utc_offset_minutes), indent=2))
    except (OSError, ValueError, KeyError, csv.Error) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
