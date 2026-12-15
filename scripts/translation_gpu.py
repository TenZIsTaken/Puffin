"""Summarize complete GPU reporting windows inside one Puffin camera route."""

import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass
from datetime import datetime
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_route as route
import translation_stats as stats


COVERAGE = "graphics queue pipeline counter coverage "
ROW = "graphics queue pipeline counters "
TWINS = "depth twin recording traffic "
UNSENT = "graphics queue unsent intervals (LARP_CARD_TIMES)"
DETAIL = "unsent overlap with last deferred recording (LARP_THIN_GAPS)"
DETAIL_PARTS = "missing_ns no_late_ns overflow_ns translate_ns between_ns after_ns".split()
DETAIL_KEYS = DETAIL_PARTS + ("frames gaps thin_ns inline_ns closing_ns sampled_ns below_one_ns "
                              "cycles calls chunks").split()
CARD = "the card's time by what ran (LARP_CARD_TIMES), per frame over "
HEADER = re.compile(
    r"(\d+) frames: graphics queue ([\d.]+) ms in \d+ kinds, compute queue ([\d.]+) ms in \d+ kinds, "
    r"([\d.]+) marks not taken \(list full\); .*?the longest stretch in ms\): (.*?); "
    r"the draws of all pipelines .*?the heaviest thirty of (\d+) as ms a frame: ?(.*)"
)
STRETCH = re.compile(r"(.+) ([\d.]+) \([\d.]+, [\d.]+\)")
DRAW = re.compile(r"(.+) ([\d.]+)")
COVERAGE_KEYS = "frames hz lists mesh_lists eligible samples groups sampled_groups".split()
ROW_KEYS = "stretches ticks samples sampled_ticks vs ps cs mesh_samples amplification mesh primitives".split()
TWIN_KEYS = ("frames depth_in depth_in_bytes depth_out depth_out_bytes stencil_in stencil_in_bytes "
             "stencil_out stencil_out_bytes compute_bytes covered covered_bytes trimmed trimmed_bytes "
             "paired_out paired_out_bytes plane_draws plane_texels unknown").split()
SEGMENTS = {"route": (0, 5), "hold1": (1, 2), "hold2": (3, 4), "pan1": (0, 1), "pan2": (2, 3), "pan3": (4, 5)}


@dataclass
class Window:
    end: datetime
    frames: int
    graphics: float
    compute: float
    missed: float
    unsent: dict
    stretches: dict
    draws: dict
    coverage: dict
    programs: dict
    twins: dict = None
    detail: dict = None


def timings(text, pattern):
    result = {}
    for row in text.split("; ") if text else ():
        match = pattern.fullmatch(row)
        if not match or match[1] in result:
            raise ValueError(f"bad or duplicate GPU timing row {row!r}")
        result[match[1]] = float(match[2])
    return result


def integers(text, keys):
    values = stats.complete_report(text, keys)
    if set(values) != set(keys):
        raise ValueError(f"incomplete GPU counter fields {text!r}")
    return values


def parse(lines):
    """Keep only the small diagnostics and markers from one runtime invocation."""
    markers, windows = [], []
    coverage, programs, unsent, detail = {}, {}, None, None
    for line in lines:
        if ("puffin: puffin build" in line or "input script: frame" in line or "frame budget frames=" in line
                or line.startswith(("[launcher] Play ", "[launcher] Game stopped"))):
            markers.append(line)
        if COVERAGE in line:
            if coverage:
                raise ValueError("duplicate GPU coverage record")
            coverage = integers(line.partition(COVERAGE)[2], COVERAGE_KEYS)
            if (not coverage["hz"] or coverage["mesh_lists"] > coverage["lists"]
                    or coverage["samples"] > coverage["eligible"]
                    or coverage["sampled_groups"] > min(coverage["groups"], coverage["samples"])):
                raise ValueError("invalid GPU counter coverage")
        elif ROW in line:
            match = re.fullmatch(r'program=(.+) (stretches=.*)', line.partition(ROW)[2].strip())
            if not coverage or not match:
                raise ValueError("unpaired GPU counter row")
            key = json.loads(match[1]) if match[1].startswith('"') else match[1]
            row = integers(match[2], ROW_KEYS)
            if (key in programs or row["mesh_samples"] > row["samples"] or row["samples"] > row["stretches"]
                    or row["sampled_ticks"] > row["ticks"]
                    or not row["samples"] and any(row[k] for k in ROW_KEYS[3:])
                    or not row["mesh_samples"] and any(row[k] for k in ROW_KEYS[-3:])):
                raise ValueError(f"inconsistent or repeated GPU program {key!r}")
            programs[key] = row
        elif DETAIL in line:
            if detail or unsent:
                raise ValueError("duplicate or late deferred recording report")
            detail = integers(line.partition(DETAIL)[2], DETAIL_KEYS)
        elif UNSENT in line:
            if unsent:
                raise ValueError("duplicate unsent report")
            unsent = line
        elif TWINS in line:
            row = integers(line.partition(TWINS)[2], TWIN_KEYS)
            if (not windows or windows[-1].twins or coverage or unsent or detail or windows[-1].frames != row["frames"]
                    or row["paired_out"] > row["stencil_out"] or row["paired_out_bytes"] > row["stencil_out_bytes"]
                    or row["compute_bytes"] + row["paired_out_bytes"] > copy_bytes(row)):
                raise ValueError("inconsistent depth twin report")
            windows[-1].twins = row
        elif CARD in line:
            match = HEADER.fullmatch(line.partition(CARD)[2].rstrip())
            end = route.timestamp(line)
            if not match or not end or int(match[1]) <= 0 or (windows and end <= windows[-1].end):
                raise ValueError("bad GPU report or nonincreasing UTC timestamp")
            frames = int(match[1])
            if coverage and (coverage["frames"] != frames or len(programs) != min(coverage["groups"], 20)
                            or sum(p["samples"] for p in programs.values()) > coverage["samples"]
                            or sum(p["ticks"] for p in programs.values()) * 1000 / coverage["hz"] / frames
                            > float(match[2]) + 0.005001):
                raise ValueError("incomplete or inconsistent GPU counter window")
            split = stats.unsent_times(unsent, frames) if unsent else {}
            if unsent and not split:
                raise ValueError("inconsistent unsent intervals")
            if split:
                split["Unsent total"] = stats.fields(unsent.partition("longest_after=")[0])["unsent_ms"]
            if detail:
                # The partition is rounded once per gap in nanoseconds.
                # The independent unsent line is rounded to 0.0001 ms/frame.
                target = split.get("Unsent in deferred translation", -1) * 1e6 * frames
                if (detail["frames"] != frames or not split
                        or abs(target - detail["thin_ns"]) > 50.001 * frames + .5 * detail["gaps"]
                        or sum(detail[k] for k in DETAIL_PARTS) != detail["thin_ns"]
                        or max(detail[k] for k in ("closing_ns", "inline_ns", "sampled_ns")) > detail["translate_ns"]
                        or detail["below_one_ns"] > detail["sampled_ns"]
                        or not detail["gaps"] and detail["thin_ns"]
                        or not detail["chunks"] and (detail["cycles"] or detail["calls"] or detail["sampled_ns"])):
                    raise ValueError("inconsistent deferred recording overlap")
            draws = timings(match[7], DRAW)
            if len(draws) != min(int(match[6]), 30):
                raise ValueError("incomplete last-stage table")
            windows.append(Window(end, frames, *map(float, match.group(2, 3, 4)), split,
                                  timings(match[5], STRETCH), draws, coverage, programs, detail=detail))
            coverage, programs, unsent, detail = {}, {}, None, None
    if coverage or programs or unsent or detail:
        raise ValueError("unfinished GPU report")
    if any(w.detail for w in windows) and not all(w.detail for w in windows):
        raise ValueError("missing deferred recording report")
    plays = list(route.plays(markers))
    if len(plays) != 1:
        raise ValueError(f"expected one play, got {len(plays)}")
    route.measure(plays[0])  # Check the stick sequence, timestamps and frame IDs.
    return plays[0], windows


def weighted(windows, attr):
    """Top lists are censored. Never treat an omitted row as zero."""
    frames, ms = Counter(), Counter()
    for w in windows:
        for key, duration in getattr(w, attr).items():
            frames[key] += w.frames
            ms[key] += w.frames * duration
    return {name: {"frames": frames[name], "ms_per_observed_frame": round(total / frames[name], 5)}
            for name, total in ms.most_common()}


def counters(windows):
    hz = {w.coverage["hz"] for w in windows if w.coverage}
    if not hz:
        return None
    if len(hz) != 1:
        raise ValueError("queue timestamp frequency changed")
    hz = hz.pop()
    by_program = defaultdict(Counter)
    totals = Counter()
    for w in windows:
        if w.coverage:
            totals.update({k: w.coverage[k] for k in ("frames", "lists", "mesh_lists", "eligible", "samples")})
        for name, row in w.programs.items():
            by_program[name].update(row)
            by_program[name]["frames"] += w.frames
    result = {}
    for name, row in sorted(by_program.items(), key=lambda item: -item[1]["ticks"]):
        n = row["samples"]
        result[name] = {
            **row,
            "ms_per_observed_frame": round(1000 * row["ticks"] / hz / row["frames"], 5),
            "us_per_sample": round(1e6 * row["sampled_ticks"] / hz / n, 5) if n else None,
        }
    return {**totals, "hz": hz, "reported_samples": sum(p["samples"] for p in result.values()), "programs": result}


def copy_bytes(row):
    return sum(row[name + "_bytes"] for name in ("depth_in", "depth_out", "stencil_in", "stencil_out"))


def twin_traffic(windows):
    totals = Counter()
    for w in windows:
        if w.twins:
            totals.update(w.twins)
    if not totals:
        return None
    # Compute and paired transfer totals are subsets. Covered and trimmed
    # payload was already avoided before the copy was recorded.
    return {**totals, "copy_bytes_per_frame": round(copy_bytes(totals) / totals["frames"], 3)}


def deferred(windows):
    if not windows[0].detail:
        return None
    totals = Counter()
    for w in windows:
        totals.update(w.detail)
    elapsed = totals["sampled_ns"]
    return dict(totals=dict(totals),
                ms_per_frame={k[:-3]: round(v / 1e6 / totals["frames"], 6)
                              for k, v in totals.items() if k.endswith("_ns")},
                sampled_cycles_per_ns=round(totals["cycles"] / elapsed, 4) if elapsed else None)


def summarize(play, windows, segment):
    a, b = SEGMENTS[segment]
    start, end = play.marks[a][0], play.marks[b][0]
    whole = [(prev.end, w) for prev, w in zip(windows, windows[1:]) if start <= prev.end < w.end <= end]
    if not whole:
        raise ValueError(f"no complete GPU windows in {segment}")
    selected = [w for _, w in whole]
    count = sum(w.frames for w in selected)
    return {
        "build": play.build,
        "segment": segment,
        "segment_frames": play.marks[b][1] - play.marks[a][1],
        "frames_in_windows": count,
        "windows": [{"from": x.isoformat() + "Z", "to": w.end.isoformat() + "Z", "frames": w.frames}
                    for x, w in whole],
        "graphics_ms_per_frame": round(sum(w.graphics * w.frames for w in selected) / count, 5),
        "compute_ms_per_frame": round(sum(w.compute * w.frames for w in selected) / count, 5),
        "peak_reported_missed_marks_per_frame": max(w.missed for w in selected),
        "unsent": weighted(selected, "unsent"),
        "last_deferred_recording": deferred(selected),
        "heaviest": weighted(selected, "stretches"),
        "draws_by_last_stage": weighted(selected, "draws"),
        "pipeline_counters": counters(selected),
        "depth_twin_traffic": twin_traffic(selected),
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path, help="single-play launcher.log file or directory")
    parser.add_argument("--segment", choices=SEGMENTS, default="route")
    args = parser.parse_args(argv)
    path = args.log / "launcher.log" if args.log.is_dir() else args.log
    try:
        with path.open(encoding="utf-8-sig", errors="replace") as lines:
            result = summarize(*parse(lines), args.segment)
    except (ValueError, OSError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
