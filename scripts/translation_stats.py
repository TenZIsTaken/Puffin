"""Compare Windows Puffin logs without changing the game or its caches."""

import argparse
from collections import Counter, deque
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
                    sample = {k: int(row[k]) for k in (
                        "pid", "private_mib", "working_set_mib", "available_ram_mib", "free_commit_mib",
                    )}
                    for key in ("system_free_bytes", "system_pagefile_bytes"):
                        if (row.get(key) or "").isdecimal():
                            sample[key] = int(row[key])
                    yield when, sample
                except (TypeError, KeyError, ValueError):
                    # Allow a partially flushed final line in an active run.
                    continue


OVER_BUDGET = {
    "over_30hz": "Frames over 30 FPS budget (%)",
    "over_40ms": "Frames over 40 ms (%)",
    "over_50ms": "Frames over 50 ms (%)",
    "over_2ticks": "Frames over 2 ticks at 30 Hz (%)",
}
WINDOW_TIMERS = {
    "present_us": "Present (ms/frame)",
    "thin_wait_us": "Thin wait (ms/frame)",
    "thin_inline_us": "Thin inline (ms/frame)",
    "thin_sleep_us": "Thin sleep (ms/frame)",
    "pso_wait_us": "Pipeline wait (ms/frame)",
    "gpu_wait_us": "GPU wait (ms/frame)",
}
SUBMIT_STAGES = (
    "lock", "plan", "blocked", "sweep", "begin", "ask_once", "steps", "preludes",
    "flush", "snapshots", "pieces_send", "texture_send", "small_send", "heap_send",
    "heap_gather", "heap_partition", "heap_stage", "heap_writers", "heap_dispatch",
    "heap_cut", "copy_signal", "tile_mappings", "card_before", "execute", "after", "sync",
)
BULK_PHASES = {"startup": "Startup", "render_phases": "Render"}
BULK_COUNTERS = {
    "two_worker_limit_ms": "two-worker limit (ms)",
    "one_worker_limit_ms": "one-worker limit (ms)",
    "two_worker_entries": "two-worker entries",
    "one_worker_entries": "one-worker entries",
    "full_recoveries": "full recoveries",
}
CLOSE_COUNTERS = ("frames", "titles", "appended", "pooled", "batches", "inline_us", "pool_us")
SPARE_COUNTERS = ("frames", "overflow", "recycled", "spare_misses")
EARLY_SPLIT_COUNTERS = {
    "probes": "Early split fence probes",
    "drained": "Early split probes caught up",
    "quarter_cuts": "Early split quarter cuts",
}
BACKLOG_COUNTERS = {
    "backlog_probes": "Queue backlog probes",
    "backlog_skips": "Splits avoided for queue backlog",
}
CARD_STRETCHES = {
    "between lists: a submission not yet sent": "Graphics gap before send",
    "between lists: a submission sent and not begun": "Graphics gap after send",
    "layer: DLSS Ray Reconstruction": "DLSS Ray Reconstruction",
}


def complete_report(line, counters):
    """These reports are emitted as one group. Ignore torn or ambiguous lines."""
    values = {}
    for key, value in re.findall(r'\b(\w+)=(\S+)', line):
        if key in values:
            return {}
        values[key] = value
    for key in counters:
        if not values.get(key, "").isdecimal():
            return {}
        values[key] = int(values[key])
    return values


def title_close_metrics(totals, frames, requested):
    """Close counts and wall times share the same measured busy windows."""
    count = totals["frames"]
    if not count:
        return {}
    result = {
        "Title close samples": totals["samples"],
        "Frames with title close timings": count,
        "Title close coverage (%)": round(100 * count / frames, 2),
        "Title closes/frame": round(totals["titles"] / count, 4),
        "Title closes appended/frame": round(totals["appended"] / count, 4),
        "Title closes pooled/frame": round(totals["pooled"] / count, 4),
        "Title close batches/frame": round(totals["batches"] / count, 4),
        "Title close inline (ms/frame)": round(totals["inline_us"] / 1000 / count, 4),
        "Title close pool (ms/frame)": round(totals["pool_us"] / 1000 / count, 4),
        "Title close total (ms/frame)": round((totals["inline_us"] + totals["pool_us"]) / 1000 / count, 4),
    }
    if requested <= {"true", "false"}:
        result["Parallel close requested"] = next(iter(requested)) if len(requested) == 1 else "mixed"
    if pair_frames := totals["pair_frames"]:
        result["Late heap pair samples"] = totals["pair_samples"]
        result["Frames with late heap pair counts"] = pair_frames
        result["Late heap pair coverage (%)"] = round(100 * pair_frames / frames, 2)
        result["Late heap pairs/frame"] = round(totals["late_heap_pairs"] / pair_frames, 4)
    if packet_frames := totals["packet_frames"]:
        result["Frames with heap packet counts"] = packet_frames
        result["Early heap packets/frame"] = round(totals["heap_packets"] / packet_frames, 4)
        result["Paired heap packets/frame"] = round(totals["heap_packet_pairs"] / packet_frames, 4)
    return result


def matching_report(line, count, previous):
    # Only one such report may occur between the interval and FPS lines.
    sample = fields(line)
    if previous is not None or sample.get("frames") != count:
        return {}
    return {k: int(v) for k, v in sample.items() if v >= 0 and v.is_integer()}


UNSENT_TIMES = {
    "before_execute_ms": "Unsent before execute",
    "thin_ms": "Unsent in deferred translation",
    "rest_execute_ms": "Unsent in remaining execute",
    "other_ms": "Unsent without attribution",
}


def unsent_times(line, count):
    """Require the entire graphics split, allowing only four-place rounding."""
    sample = fields(line.partition("longest_after=")[0])
    if sample.get("frames") != count or any(sample.get(k, -1) < 0 for k in (*UNSENT_TIMES, "unsent_ms")):
        return {}
    if abs(sum(sample[k] for k in UNSENT_TIMES) - sample["unsent_ms"]) > 0.000251:
        return {}
    return {label: sample[k] for k, label in UNSENT_TIMES.items()}


def card_times(line, count):
    """Read per-frame milliseconds for the graphics and compute queues."""
    marker = f"the card's time by what ran (LARP_CARD_TIMES), per frame over {count} frames:"
    _, found, report = line.partition(marker)
    if not found:
        return {}
    times = {}
    for queue in ("graphics", "compute"):
        match = re.search(rf"\b{queue} queue (\d+(?:\.\d+)?) ms\b", report)
        if match:
            times[f"{queue.title()} queue"] = float(match[1])
    # The list is truncated to the 40 heaviest entries. Require exact names
    # so compute-tagged gaps and breakdowns by wait type cannot count twice.
    for name, label in CARD_STRETCHES.items():
        match = re.search(rf"(?:\): |; ){re.escape(name)} (\d+(?:\.\d+)?) \(", report)
        if match:
            times[label] = float(match[1])
    return times


def budget_metrics(totals, measured):
    """Each optional counter covers only its own measured busy frames."""
    if not totals["frames"]:
        return {}
    result = {"Frames with budget reports": totals["frames"]}
    for key, label in OVER_BUDGET.items():
        if measured[key]:
            result[label] = round(totals[key] * 100 / measured[key], 2)
    for key, label in WINDOW_TIMERS.items():
        if measured[key]:
            result[label] = round(totals[key] / 1000 / measured[key], 4)
    if measured["dropped"]:
        result["Missing pipeline draws (measured)"] = totals["dropped"]
    return result


def summarize(lines, min_draws=1000, memory=()):
    start = startup = stop = batch = None
    first = last = dlss = None
    result = {}
    freed = 0
    late = {}
    compaction = {}
    heap_free = []
    slab_slack = []
    object_slack = []
    pooled_copy_slack = []
    objects = None
    growth = {}
    frames = us = calls = prep = drops = 0
    budget = stages = closes = spares = card_frames = None
    totals, measured = Counter(), Counter()
    close_totals, close_requests = Counter(), set()
    spare_totals, spare_modes = Counter(), set()
    profile_ms, profile_frames = Counter(), Counter()
    unsent = None
    targets_seen = False
    p99 = []
    hitches = []
    planner_frames = cost = checks = violations = 0
    samples = over = 0
    playing = False
    for line in lines:
        # cardzones can print diagnostic lines before the queue totals.
        # Any unrelated line still breaks the association with the FPS line.
        if card_frames:
            if ("graphics queue pipeline counter coverage " in line
                    or "graphics queue pipeline counters " in line):
                continue
            if "graphics queue unsent intervals (LARP_CARD_TIMES)" in line and not targets_seen:
                unsent = unsent_times(line, card_frames) if unsent is None else {}
                continue
            if "draws by last stage and live/requested color targets (LARP_CARD_TIMES=rt)" in line and not targets_seen:
                targets_seen = True
                continue
            card = card_times(line, card_frames)
            if card:
                result["Frames with GPU timings"] = result.get("Frames with GPU timings", 0) + card_frames
                if unsent:
                    card.update(unsent)
                    result["Frames with unsent timings"] = result.get("Frames with unsent timings", 0) + card_frames
                for label, ms in card.items():
                    profile_ms[label] += ms * card_frames
                    profile_frames[label] += card_frames
            card_frames = None
            unsent = None
            targets_seen = False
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
        if "host pipeline workers: Windows bulk memory pressure" in line:
            # The worker already counts overlapping holds once, assigning
            # the union to startup. Later, disjoint waits are fresh totals.
            report = complete_report(line, BULK_COUNTERS)
            if phase := BULK_PHASES.get(report.get("phase", "").strip('"')):
                groups = f"{phase} bulk groups"
                result[groups] = result.get(groups, 0) + 1
                for key, label in BULK_COUNTERS.items():
                    name = f"{phase} {label}"
                    result[name] = result.get(name, 0) + report[key]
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
            budget = stages = closes = spares = None
        if batch and "frame budget " in line:
            budget = matching_report(line, int(batch[1]), budget)
        if batch and "submission stage totals " in line:
            stages = matching_report(line, int(batch[1]), stages)
        if batch and "submission title close totals" in line:
            closes = complete_report(line, CLOSE_COUNTERS) if closes is None else {}
        if batch and "deferred spare host totals " in line:
            spares = complete_report(line, SPARE_COUNTERS) if spares is None else {}
        if "draws/frame" in line:
            window = re.search(r"([\d.]+) ms preparing.*?(\d+) draws/frame.*?frame: (\d+) without", line)
            if window and batch and int(batch[1]) > 0:
                count = int(batch[1])
                # The FPS line summarizes the tail of a longer interval. Use
                # exact totals when available, including for the menu filter.
                b = budget or {}
                draws = b.get("draws", int(window[2]) * count)
                if draws >= min_draws * count:
                    card_frames = count
                    frames += count
                    us += int(batch[3])
                    p99.append(float(batch[2]))
                    calls += draws
                    prep += b["prep_us"] / 1000 if "prep_us" in b else float(window[1]) * count
                    drops = max(drops, b["dropped"] / count if "dropped" in b else int(window[3]))
                    for key, value in b.items():
                        if key in OVER_BUDGET and value > count:
                            continue
                        totals[key] += value
                        measured[key] += count
                    if stages and any(s + "_us" in stages for s in SUBMIT_STAGES):
                        result["Frames with submit timings"] = result.get("Frames with submit timings", 0) + count
                        for stage in SUBMIT_STAGES:
                            if (key := stage + "_us") in stages:
                                label = f"Submit {stage}"
                                profile_ms[label] += stages[key] / 1000
                                profile_frames[label] += count
                    if spares and spares["frames"] == count and spares.get("enabled") in ("true", "false"):
                        spare_modes.add(spares["enabled"])
                        for key in SPARE_COUNTERS:
                            spare_totals[key] += spares[key]
                    if closes and closes["frames"] == count:
                        close_totals["samples"] += 1
                        close_requests.add(closes.get("requested"))
                        for key in CLOSE_COUNTERS:
                            close_totals[key] += closes[key]
                        # Earlier builds report close timings without counting
                        # paired copy batches. Only explicit counts have weight.
                        pairs = closes.get("late_heap_pairs", "")
                        if pairs.isdecimal():
                            close_totals["pair_samples"] += 1
                            close_totals["pair_frames"] += count
                            close_totals["late_heap_pairs"] += int(pairs)
                        packets = closes.get("heap_packets", "")
                        joined = closes.get("heap_packet_pairs", "")
                        if packets.isdecimal() and joined.isdecimal():
                            close_totals["packet_frames"] += count
                            close_totals["heap_packets"] += int(packets)
                            close_totals["heap_packet_pairs"] += int(joined)
            batch = budget = stages = closes = spares = None
        if "hitch: frame interval" in line:
            h = fields(line)
            if h.get("draws", 0) >= min_draws:
                hitches.append(h)
        # The submission thread samples these deltas on its own clock.
        if "graphics queue early split totals " in line:
            if report := complete_report(line, EARLY_SPLIT_COUNTERS):
                result["Early split reports"] = result.get("Early split reports", 0) + 1
                for key, label in EARLY_SPLIT_COUNTERS.items():
                    result[label] = result.get(label, 0) + report[key]
                # Earlier versions omit both fields. Don't turn a partial
                # report into apparent evidence the queue was always idle.
                backlog = complete_report(line, BACKLOG_COUNTERS)
                if backlog and backlog["backlog_skips"] <= backlog["backlog_probes"]:
                    for key, label in BACKLOG_COUNTERS.items():
                        result[label] = result.get(label, 0) + backlog[key]
        if "send as prepared (" in line:
            s = fields(line)
            if "order_violations" in s and "sent_with_unsent_dependency" in s:
                checks += 1
                violations += s["order_violations"] + s["sent_with_unsent_dependency"]
            if s.get("split_calls") and "plan_check_ms_per_frame" in s:
                planner_frames += s["frames"]
                cost += s["plan_check_ms_per_frame"] * s["frames"]
        if "DLSS: feature made " in line:
            feature = complete_report(line, ("create_us",))
            if feature and feature.get("ray_reconstruction") == "false":
                standby = feature.get("standby")
                if standby in ("true", "false"):
                    kind = "standby" if standby == "true" else "on demand"
                    key = f"Longest SR creation {kind} (ms)"
                    result[key] = max(result.get(key, 0), feature["create_us"] / 1000)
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
        if (playing or frames) and "host buffer heap space" in line:
            pool = re.search(r'\bkind="?(upload|readback|shared)"?(?=\s|$)', line)
            s = complete_report(line, ("capacity_kib", "grows", "free_kib", "empty_kib", "largest_kib"))
            if pool and s and s["empty_kib"] <= s["free_kib"] <= s["capacity_kib"] and s["largest_kib"] <= s["free_kib"]:
                key = pool[1]
                growth.setdefault(key, []).append(s["grows"])
                result[f"Last {key} heap capacity (MiB)"] = round(s["capacity_kib"] / 1024, 2)
                result[f"Last free in partial {key} heaps (MiB)"] = round((s["free_kib"] - s["empty_kib"]) / 1024, 2)
                result[f"Last empty {key} heaps (MiB)"] = round(s["empty_kib"] / 1024, 2)
        if (playing or frames) and "card buffer heap space" in line:
            s = fields(line)
            objects = None
            if "buffer_capacity_kib" in s:
                result["Last buffer heap capacity (MiB)"] = round(s["buffer_capacity_kib"] / 1024, 2)
            if "buffer_compact_grows" in s:
                growth.setdefault("compact buffer", []).append(int(s["buffer_compact_grows"]))
                result["Compact buffer heaps created (cumulative)"] = int(s["buffer_compact_grows"])
            for key in ("buffer", "tile", "object"):
                if key + "_grows" in s:
                    growth.setdefault(key, []).append(int(s[key + "_grows"]))
            if "object_capacity_kib" in s and "object_live_kib" in s:
                objects = s["object_live_kib"], s["object_capacity_kib"]
                result["Last live object buffers (MiB)"] = round(objects[0] / 1024, 2)
                result["Last object heap capacity (MiB)"] = round(objects[1] / 1024, 2)
                object_slack.append((objects[1] - objects[0]) / 1024)
            if "object_largest_kib" in s:
                result["Last largest object span (MiB)"] = round(s["object_largest_kib"] / 1024, 2)
            if "object_empty_kib" in s:
                result["Last empty object heaps (MiB)"] = round(s["object_empty_kib"] / 1024, 2)
            if all(f"{k}_{m}_kib" in s for k in ("buffer", "tile") for m in ("free", "empty")):
                partial = sum(s[f"{k}_free_kib"] - s[f"{k}_empty_kib"] for k in ("buffer", "tile"))
                empty = s["buffer_empty_kib"] + s["tile_empty_kib"]
                if objects and "object_empty_kib" in s:
                    partial += objects[1] - objects[0] - s["object_empty_kib"]
                    empty += s["object_empty_kib"]
                heap_free.append(partial / 1024)
                result["Last empty card heaps (MiB)"] = round(empty / 1024, 2)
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
                # The allocator may skip a busy heap lock. Pair only the
                # counters from this summary, never a previous sample.
                if objects:
                    pooled_copy_slack.append((capacity - live + objects[1] - objects[0]) / 1024)
            objects = None
        if "card memory summary" in line:
            objects = None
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
    if object_slack:
        result["Mean unused object heap capacity (MiB)"] = round(sum(object_slack) / len(object_slack), 2)
    else:
        # Older builds used copy slabs exclusively for pooled copies.
        pooled_copy_slack = slab_slack
    if pooled_copy_slack:
        result["Mean unused pooled copy capacity (MiB)"] = round(sum(pooled_copy_slack) / len(pooled_copy_slack), 2)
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
            free = [v["system_free_bytes"] for v in rows if "system_free_bytes" in v]
            page = [v["system_pagefile_bytes"] for v in rows if "system_pagefile_bytes" in v]
            if free:
                result["Min free on Windows volume (GB)"] = round(min(free) / 1e9, 2)
            if page:
                result["Min Windows volume pagefile (GB)"] = round(min(page) / 1e9, 2)
                result["Max Windows volume pagefile (GB)"] = round(max(page) / 1e9, 2)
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
            "Max missing pipelines/frame (window avg)": round(drops, 4),
            "Busy hitches/min (approx)": round(len(hitches) * 60e6 / us, 2),
        })
        result.update(budget_metrics(totals, measured))
        result.update(title_close_metrics(close_totals, frames, close_requests))
        if covered := spare_totals["frames"]:
            result["Frames with spare list counts"] = covered
            result["Spare list recycling"] = next(iter(spare_modes)) if len(spare_modes) == 1 else "mixed"
            result["Deferred wrapper overflows/frame"] = round(spare_totals["overflow"] / covered, 4)
            result["Spare host lists recycled/frame"] = round(spare_totals["recycled"] / covered, 4)
            result["Spare host pool misses/frame"] = round(spare_totals["spare_misses"] / covered, 4)
        for label, count in profile_frames.items():
            result[f"{label} (ms/frame)"] = round(profile_ms[label] / count, 4)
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
                if ("Frames" in stats or "Startup queue (s)" in stats or "Logged busy hitches" in stats
                        or "Early split reports" in stats
                        or any(f"{phase} bulk groups" in stats for phase in BULK_PHASES.values())):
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
           col.get("Missing pipeline draws (measured)") or
           col.get("Order or dependency violations") for col in columns):
        print("WARNING: missing pipelines or order violations in these runs. Check rendering before scoring.")
    keys = dict.fromkeys(k for col in columns for k in col)
    print(f"{'Metric':42}" + "".join(f"{n:>13}" for n in range(1, len(columns) + 1)))
    for key in keys:
        print(f"{key:42}" + "".join(f"{col.get(key, '-'):>13}" for col in columns))
    print(f"Busy windows and individual hitches each require {args.min_draws}+ draws.")
    print("Hitch timers overlap. Hitch and window boundaries can differ. Split planner costs use windows with splits.")
    if any("Early split reports" in col for col in columns):
        print("Early split totals sum complete reports across the run, sampled separately from busy frames.")
    if any("Frames with budget reports" in col for col in columns):
        print("Budget percentages and timers use only matching windows that report each counter.")
    if any("Frames with submit timings" in col for col in columns):
        print("Older submit timings include heap, fence and tile work in small_send. Stage boundaries differ.")
    if any("Title close samples" in col for col in columns):
        print("Title close timings cover earlier parked lists within preludes. Coverage is the share of busy frames measured.")
    if any(f"{phase} bulk groups" in col for col in columns for phase in BULK_PHASES.values()):
        print("Worker limits count time with pending work. Startup includes overlapping render holds.")
    if any("Submit heap_gather (ms/frame)" in col for col in columns):
        print("Heap gather, partition, stage, writers and dispatch are included in heap_send.")
    if any("Frames with GPU timings" in col for col in columns):
        print("Graphics gaps and DLSS times average only the windows listing them among the 40 heaviest entries.")
    if any("Median hitch thin_inline_ms" in col or "Thin wait (ms/frame)" in col for col in columns):
        print("Thin wait includes inline translation and condition waits. Heap slack is not necessarily reclaimable.")
    if any("New slab heaps between samples" in col for col in columns):
        print("New heaps count successful creations between the first and last reports for each pool.")
    print("Render work timers sum across threads. DLSS memory samples use reports after first evaluation.")
    print("A dash indicates missing data. Compare the same warmed route and graphics settings.")


if __name__ == "__main__":
    main()
