"""Collect read-only device-wide NVIDIA GPM samples or align them to a Puffin route."""

import argparse
from contextlib import ExitStack
import csv
from datetime import datetime, timezone
import json
import math
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_route import SEGMENTS, measure, plays


METRICS = ("GRAPHICS_UTIL", "SM_UTIL", "SM_OCCUPANCY", "INTEGER_UTIL", "ANY_TENSOR_UTIL",
           "DRAM_BW_UTIL", "FP32_UTIL", "FP16_UTIL", "PCIE_TX_PER_SEC", "PCIE_RX_PER_SEC")
COLUMNS = ("begin", "end", "power_mw", "clock_mhz", *METRICS)


def collect(root, index, interval, seconds):
    # Optional dependency. Never enable streaming or change device settings.
    import pynvml as nv

    if not 0.1 <= interval <= 1 or not interval <= seconds <= 86400:
        raise ValueError("use 0.1–1 second samples, for up to one day")
    with ExitStack() as stack:
        nv.nvmlInit()
        stack.callback(nv.nvmlShutdown)
        device = nv.nvmlDeviceGetHandleByIndex(index)
        if not nv.nvmlGpmQueryDeviceSupport(device).isSupportedDevice:
            raise ValueError("GPM unsupported on selected device")
        handles = []
        for _ in range(2):
            handles.append(nv.nvmlGpmSampleAlloc())
            stack.callback(nv.nvmlGpmSampleFree, handles[-1])
        a, b = handles
        request = nv.c_nvmlGpmMetricsGet_t()
        request.version = nv.NVML_GPM_METRICS_GET_VERSION
        request.numMetrics = len(METRICS)
        for i, key in enumerate(METRICS):
            request.metrics[i].metricId = getattr(nv, "NVML_GPM_METRIC_" + key)
        info = dict(device=nv.nvmlDeviceGetName(device), index=index,
                    driver=nv.nvmlSystemGetDriverVersion(), nvml=nv.nvmlSystemGetNVMLVersion(),
                    interval_seconds=interval)
        output = stack.enter_context((root / "gpm.csv").open("x", newline=""))
        writer = csv.writer(output)
        writer.writerow(COLUMNS)
        nv.nvmlGpmSampleGet(device, a)
        begin = datetime.now(timezone.utc)
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline and not (root / "exit.json").exists():
            time.sleep(interval)
            nv.nvmlGpmSampleGet(device, b)
            end = datetime.now(timezone.utc)
            request.sample1, request.sample2 = a, b
            nv.nvmlGpmMetricsGet(request)
            values = []
            for i, key in enumerate(METRICS):
                metric = request.metrics[i]
                if metric.nvmlReturn != nv.NVML_SUCCESS or not math.isfinite(metric.value):
                    raise ValueError(f"{key} unavailable (NVML status {metric.nvmlReturn})")
                values.append(metric.value)
            if "units" not in info:
                info["units"] = {k: request.metrics[i].metricInfo.unit.decode() for i, k in enumerate(METRICS)}
                with (root / "gpm-device.json").open("x") as meta:
                    json.dump(info, meta, indent=2)
            writer.writerow([begin.isoformat(), end.isoformat(), nv.nvmlDeviceGetPowerUsage(device),
                             nv.nvmlDeviceGetClockInfo(device, nv.NVML_CLOCK_GRAPHICS), *values])
            output.flush()
            a, b, begin = b, a, end


def stamp(value):
    when = datetime.fromisoformat(value)
    if when.tzinfo is None:
        raise ValueError("sample missing time zone")
    return when.astimezone(timezone.utc).replace(tzinfo=None)


def samples(path):
    previous = None
    with path.open(encoding="utf-8-sig", newline="") as src:
        reader = csv.DictReader(src)
        if reader.fieldnames != list(COLUMNS):
            raise ValueError("unexpected GPM fields")
        for row in reader:
            if None in row or None in row.values():
                raise ValueError(f"incomplete or extra field on line {reader.line_num}")
            begin, end = stamp(row["begin"]), stamp(row["end"])
            if begin >= end or (previous is not None and begin != previous):
                raise ValueError(f"non-contiguous sample on line {reader.line_num}")
            previous = end
            values = {key: float(row[key]) for key in COLUMNS[2:]}
            for key, value in values.items():
                if not math.isfinite(value) or value < 0 or (key in METRICS[:-2] and value > 100):
                    raise ValueError(f"invalid {key} on line {reader.line_num}")
            yield begin, end, values


def summarize(rows, start, stop):
    # Do not assign averages that span input changes to either adjacent segment.
    if not rows or rows[0][0] > start or rows[-1][1] < stop:
        raise ValueError("GPM does not span the selected route")
    use = [((b - a).total_seconds(), v) for a, b, v in rows if start <= a and b <= stop]
    if not use:
        raise ValueError("no whole GPM samples in segment")
    duration = sum(t for t, _ in use)
    avg = {k: round(sum(t * v[k] for t, v in use) / duration, 4) for k in COLUMNS[2:]}
    return dict(samples=len(use), covered_seconds=round(duration, 6),
                uncovered_seconds=round((stop - start).total_seconds() - duration, 6),
                max_sample_seconds=max(t for t, _ in use), weighted_mean=avg)


def analyze(root):
    with (root / "launcher.log").open(encoding="utf-8-sig", errors="replace") as log:
        play, = plays(log)
    route = measure(play)
    times = [mark[0] for mark in play.marks]
    rows = list(samples(root / "gpm.csv"))
    spans = [("Route", times[0], times[-1]), *zip(SEGMENTS, times, times[1:])]
    return dict(route=route, segments={name: summarize(rows, a, b) for name, a, b in spans})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("--collect", action="store_true", help="sample until exit.json or timeout")
    parser.add_argument("--index", type=int, default=0, help="NVML device index")
    parser.add_argument("--interval", type=float, default=0.25, help="seconds between samples")
    parser.add_argument("--seconds", type=float, default=600)
    args = parser.parse_args()
    try:
        if args.collect:
            collect(args.run, args.index, args.interval, args.seconds)
        else:
            print(json.dumps(analyze(args.run), indent=2))
    except (OSError, ValueError, KeyError, ImportError, csv.Error) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
