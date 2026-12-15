"""Compare Windows Puffin logs without changing the game or its caches."""

import argparse
from collections import deque
import csv
from datetime import datetime, timezone
from itertools import groupby
from math import ceil
from pathlib import Path
import re
from statistics import median


def fields(line):
    return {k: float(v) for k, v in re.findall(r"\b(\w+)=(-?\d+(?:\.\d+)?)", line)}


def sessions(lines):
    """Keep one pass through large launcher logs. Consume each group before advancing."""
    number = 0
    active = False
    built = False

    def session(line):
        nonlocal number, active, built
        if line.startswith("[launcher] Play "):
            number += 1
            active, built = True, False
        elif line.startswith("[launcher] Game stopped"):
            active, built = False, False
        elif "puffin: puffin build" in line:
            if built or not active:
                number += 1
            active, built = True, True
        return number

    for _, group in groupby(lines, session):
        yield group


def memory_samples(directory):
    for path in directory.glob("memory-*.csv"):
        with path.open(encoding="utf-8", newline="") as stream:
            for row in csv.DictReader(stream):
                try:
                    when = datetime.fromisoformat(row["utc"]).astimezone(timezone.utc).replace(tzinfo=None)
                    yield when, {k: int(row[k]) for k in (
                        "pid", "private_mib", "working_set_mib", "available_ram_mib", "free_commit_mib",
                    )}
                except (TypeError, KeyError, ValueError):
                    # Allow a partially flushed final line in an active run.
                    continue


def summarize(lines, min_draws=1000, memory=()):
    start = startup = stop = batch = None
    first = last = dlss = None
    result = {}
    freed = 0
    late = {}
    compaction = {}
    heap_free = []
    slab_slack = []
    growth = {}
    frames = us = calls = prep = drops = 0
    p99 = []
    hitches = []
    planner_frames = cost = checks = violations = 0
    samples = over = 0
    playing = False
    for line in lines:
        if memory and (when := timestamp(line)):
            first = min(when, first or when)
            last = max(when, last or when)
        if "puffin: puffin build" in line:
            build = re.search(r'PUFFIN-BUILD-ID:([^;"]+)', line)
            if build:
                result["Build"] = build[1]
        if "options set:" in line:
            # Overrides follow the saved values. Last occurrence wins.
            for k, v in re.findall(r"\b(frame_rate|frame_generation|reflex|ray_reconstruction)=([\w.]+)", line):
                result[k] = v
        if "streamed memory:" in line:
            match = re.search(r"category target (\d+) MB", line)
            if match:
                result["Stream target (MiB)"] = int(match[1])
        if "host pipeline workers: started" in line:
            start = timestamp(line)
            workers = fields(line).get("workers")
            if workers is not None:
                result["Startup workers"] = int(workers)
        if "startup queue drained" in line and start and startup is None:
            stop = timestamp(line)
            if stop:
                startup = (stop - start).total_seconds()
                s = fields(line)
                for k in ("made", "manifest_skipped", "skipped_with_blob"):
                    if k in s:
                        result[f"Queue {k}"] = int(s[k])
        if "render phases cache reuse" in line:
            s = fields(line)
            for k in ("shader_hits", "shader_misses", "loaded_with_blob", "made_without",
                      "damaged", "refused", "write_failed", "host_create_ms", "translate_ms"):
                if k in s:
                    result[f"Render {k}"] = int(s[k])
        if "render phases are built" in line:
            s = fields(line)
            if "ms" in s:
                result["Render hold (ms)"] = int(s["ms"])
            end = timestamp(line)
            if s.get("queued_at_its_start") and stop and end and end >= stop:
                result["Hold after drain (s)"] = round((end - stop).total_seconds(), 2)
        if "shed DXIL blobs after warmup" in line:
            s = fields(line)
            freed += s.get("freed_mb", 0)
            if "elapsed_ms" in s:
                label = "Longest shader cleanup (ms)"
                result[label] = max(result.get(label, 0), int(s["elapsed_ms"]))
        if "mip handles: concurrent texture requests shared" in line:
            for k, v in fields(line).items():
                late[k] = late.get(k, 0) + int(v)
        for marker, key in (("Lowest free commit", "Min free commit (MiB)"),
                            ("Lowest available RAM", "Min available RAM (MiB)"),
                            ("Peak working set MiB", "Peak working set (MiB)")):
            if marker in line:
                value = re.search(r"([\d,]+)(?: MiB)?\s*$", line)
                if value:
                    result[key] = int(value[1].replace(",", ""))
        if "times between presents over" in line:
            batch = re.search(r"over (\d+) frames:.*?99th ([\d.]+),.*?total interval (\d+) us", line)
        if "draws/frame" in line:
            window = re.search(r"([\d.]+) ms preparing.*?(\d+) draws/frame.*?frame: (\d+) without", line)
            if window and batch and int(window[2]) >= min_draws:
                count = int(batch[1])
                frames += count
                us += int(batch[3])
                p99.append(float(batch[2]))
                calls += int(window[2]) * count
                prep += float(window[1]) * count
                drops = max(drops, int(window[3]))
            batch = None
        if "hitch: frame interval" in line:
            h = fields(line)
            if h.get("draws", 0) >= min_draws:
                hitches.append(h)
        if "send as prepared (" in line:
            s = fields(line)
            if "order_violations" in s and "sent_with_unsent_dependency" in s:
                checks += 1
                violations += s["order_violations"] + s["sent_with_unsent_dependency"]
            if s.get("split_calls") and "plan_check_ms_per_frame" in s:
                planner_frames += s["frames"]
                cost += s["plan_check_ms_per_frame"] * s["frames"]
        if "DLSS: first frame evaluated" in line:
            playing = True
            dlss = dlss or timestamp(line)
            for k, v in re.findall(r"\b(input|output)=(\d+x\d+)", line):
                result[f"DLSS {k}"] = v
        # Include heap measurements with non-DLSS upscalers too. Retain
        # the original DLSS boundary for the older budget series below.
        if (playing or frames) and "mip compaction work" in line:
            for k, v in fields(line).items():
                compaction[k] = compaction.get(k, 0) + int(v)
        if (playing or frames) and "card buffer heap space" in line:
            s = fields(line)
            for key in ("buffer", "tile"):
                if key + "_grows" in s:
                    growth.setdefault(key, []).append(int(s[key + "_grows"]))
            if all(f"{k}_{m}_kib" in s for k in ("buffer", "tile") for m in ("free", "empty")):
                partial = sum(s[f"{k}_free_kib"] - s[f"{k}_empty_kib"] for k in ("buffer", "tile"))
                heap_free.append(partial / 1024)
                result["Last empty card heaps (MiB)"] = round((s["buffer_empty_kib"] + s["tile_empty_kib"]) / 1024, 2)
            if "buffer_largest_kib" in s:
                result["Last largest buffer span (MiB)"] = round(s["buffer_largest_kib"] / 1024, 2)
        if (playing or frames) and "buffer slab usage" in line:
            s = fields(line)
            if "slab_grows" in s:
                growth.setdefault("slab", []).append(int(s["slab_grows"]))
            # Shared slabs are CPU visible. Only count these two device-local families.
            if all(f"{k}_{m}_kib" in s for k in ("owned", "uploaded") for m in ("live", "capacity")):
                live = sum(s[f"{k}_live_kib"] for k in ("owned", "uploaded"))
                capacity = sum(s[f"{k}_capacity_kib"] for k in ("owned", "uploaded"))
                result["Last live copy slabs (MiB)"] = round(live / 1024, 2)
                result["Last copy slab capacity (MiB)"] = round(capacity / 1024, 2)
                slab_slack.append((capacity - live) / 1024)
        if playing and "card memory summary" in line:
            s = fields(line)
            if copies := re.search(r"\bCopies (\d+)", line):
                result.setdefault("First Copies sample (MiB)", int(copies[1]))
                result["Last Copies sample (MiB)"] = int(copies[1])
            if "min_headroom_mb" in s:
                label = "Lowest VRAM margin (MiB)"
                result[label] = min(result.get(label, s["min_headroom_mb"]), int(s["min_headroom_mb"]))
            for key in ("moved", "moved_mb", "no_room"):
                if key in s:
                    result[f"Last compaction {key} (cumulative)"] = int(s[key])
            if "at_budget_samples" in s and "budget_samples" in s:
                over += s["at_budget_samples"]
                samples += s["budget_samples"]
            if "card_mb" in s and "budget_mb" in s:
                result["Last VRAM margin (MiB)"] = int(s["budget_mb"] - s["card_mb"])
            if "kept_mb" in s:
                label = "Max reported kept textures (MiB)"
                result[label] = max(result.get(label, 0), int(s["kept_mb"]))

    # Process-lifetime counters can include substantial startup work.
    # Each series is independent because allocator reports may skip a busy lock.
    for key, counts in growth.items():
        if len(counts) >= 2 and all(b >= a for a, b in zip(counts, counts[1:])):
            result[f"New {key} heaps between samples"] = counts[-1] - counts[0]
    if heap_free:
        result["Mean free in partial card heaps (MiB)"] = round(sum(heap_free) / len(heap_free), 2)
    if slab_slack:
        result["Mean unused copy slab capacity (MiB)"] = round(sum(slab_slack) / len(slab_slack), 2)
    if compaction.get("passes"):
        for key in ("slots", "refreshed", "examined", "candidates"):
            if key in compaction:
                result[f"Mip {key} per scan"] = round(compaction[key] / compaction["passes"], 1)
        if "prioritized" in compaction:
            result["Mip candidates prioritized"] = compaction["prioritized"]
    if first and last:
        matched = [(t, v) for t, v in memory if first <= t <= last]
        # A single launcher log can be replayed from different processes.
        # Do not mix process counters from overlapping executions.
        if len({v["pid"] for _, v in matched}) == 1:
            rows = [v for _, v in matched]
            result["Windows memory samples"] = len(rows)
            result["Sampled peak private (MiB)"] = max(v["private_mib"] for v in rows)
            result["Sampled peak resident (MiB)"] = max(v["working_set_mib"] for v in rows)
            result["Sampled min free commit (MiB)"] = min(v["free_commit_mib"] for v in rows)
            result["Sampled min available RAM (MiB)"] = min(v["available_ram_mib"] for v in rows)
            after = [v for t, v in matched if dlss and t >= dlss]
            if after:
                result["Median private after DLSS (MiB)"] = round(median(v["private_mib"] for v in after))
                result["Median resident after DLSS (MiB)"] = round(median(v["working_set_mib"] for v in after))
    if freed:
        result["Shader bytes released (MiB)"] = round(freed, 1)
    for k, v in late.items():
        result[f"Shared {k}"] = v
    if startup is not None:
        result["Startup queue (s)"] = round(startup, 1)
    if frames and us:
        result.update({
            "Busy windows (s)": round(us / 1e6, 1),
            "Frames": frames,
            "FPS": round(frames * 1e6 / us, 2),
            "Mean frame (ms)": round(us / 1000 / frames, 2),
            "Median window p99 (ms)": round(median(p99), 2),
            "Draws/frame": round(calls / frames),
            "Preparation (ms/frame)": round(prep / frames, 2),
            "Max missing pipelines/frame (window avg)": drops,
            "Busy hitches/min (approx)": round(len(hitches) * 60e6 / us, 2),
        })
    if hitches or frames:
        result["Logged busy hitches"] = len(hitches)
    for key in ("dt_ms", "pso_wait_ms", "prep_ms", "thin_wait_ms", "thin_inline_ms",
                "thin_sleep_ms", "present_ms", "gpu_wait_ms", "reflex_ms"):
        values = [h[key] for h in hitches if key in h]
        if values:
            if key != "dt_ms":
                result[f"Hitches with {key} > 0"] = sum(v > 0 for v in values)
            result[f"Median hitch {key}"] = round(median(values), 2)
            result[f"p95 hitch {key}"] = sorted(values)[ceil(len(values) * 0.95) - 1]
    making = [h["making"] for h in hitches if "making" in h]
    if making:
        result["Hitches with pipelines in progress"] = sum(v > 0 for v in making)
    if planner_frames:
        result["Split planner (ms/frame)"] = round(cost / planner_frames, 3)
    if checks:
        result["Order or dependency violations"] = int(violations)
    if samples:
        result["DLSS VRAM samples"] = int(samples)
        result["DLSS samples at VRAM budget (%)"] = round(over * 100 / samples, 1)
    return result


def timestamp(line):
    stamp = re.search(r"\d{4}-\d\d-\d\dT[\d:.]+Z", line)
    if stamp:
        return datetime.fromisoformat(stamp[0][:-1])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", nargs="+", type=Path)
    parser.add_argument("--min-draws", type=int, default=1000)
    parser.add_argument("--last", type=int, help="show only the most recent N measured sessions per file")
    parser.add_argument("--memory", action="store_true", help="match memory-*.csv beside each log by UTC")
    args = parser.parse_args()
    if args.last is not None and args.last < 1:
        parser.error("--last must be positive")
    columns = []
    for path in args.logs:
        selected = deque(maxlen=args.last)
        memory = list(memory_samples(path.parent)) if args.memory else ()
        with path.open(encoding="utf-8", errors="replace") as lines:
            for group in sessions(lines):
                stats = summarize(group, args.min_draws, memory)
                if "Frames" in stats or "Startup queue (s)" in stats or "Logged busy hitches" in stats:
                    selected.append(stats)
        for stats in selected:
            build = stats.pop("Build", "unknown build")
            columns.append(stats)
            print(f"[{len(columns)}] {path.parent.parent.name}/{path.name} ({build})")
    if not columns:
        parser.error("No Puffin measurements found")
    profile = ("DLSS input", "DLSS output", "frame_rate", "frame_generation",
               "reflex", "ray_reconstruction", "Stream target (MiB)")
    if len({tuple(col.get(key) for key in profile) for col in columns}) > 1:
        print("WARNING: graphics profiles differ or are incomplete. Avoid attributing FPS changes to code.")
    if any(col.get("Max missing pipelines/frame (window avg)") or
           col.get("Order or dependency violations") for col in columns):
        print("WARNING: missing pipelines or order violations in these runs. Check rendering before scoring.")
    keys = dict.fromkeys(k for col in columns for k in col)
    print(f"{'Metric':42}" + "".join(f"{n:>13}" for n in range(1, len(columns) + 1)))
    for key in keys:
        print(f"{key:42}" + "".join(f"{col.get(key, '-'):>13}" for col in columns))
    print(f"Busy windows and individual hitches each require {args.min_draws}+ draws.")
    print("Hitch timers overlap. Hitch and window boundaries can differ. Split planner costs use windows with splits.")
    if any("Median hitch thin_inline_ms" in col for col in columns):
        print("Thin wait includes inline translation and condition waits. Heap slack is not necessarily reclaimable.")
    if any("New slab heaps between samples" in col for col in columns):
        print("New heaps count successful creations between the first and last reports for each pool.")
    print("Render work timers sum across threads. DLSS memory samples use reports after first evaluation.")
    print("A dash indicates missing data. Compare the same warmed route and graphics settings.")


if __name__ == "__main__":
    main()
