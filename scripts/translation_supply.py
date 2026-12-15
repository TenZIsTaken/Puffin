"""Join Puffin CPU, graphics queue and GPM windows for one diagnostic route."""

import argparse
import csv
from dataclasses import dataclass
from datetime import datetime, timezone
import json
from math import isfinite
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_gpu as gpu
import translation_route as route
import translation_stats as stats

HITCH = "hitch: frame interval exceeded threshold"
BUDGET = "frame budget frames="
PRESENT = "present interval sequence end="
READY = "the time submissions stood sent and not begun (LARP_CARD_TIMES), per frame over "
SENT = "between lists: a submission sent and not begun"
COPY = "behind a wait for the copy queue"
FREE = "no wait put on the queue"
GPM = ("GRAPHICS_UTIL", "SM_UTIL", "SM_OCCUPANCY", "DRAM_BW_UTIL")
ROW = re.compile(
    r"(.+?) (\d+\.\d+) ms in \d+\.\d+ stretches, of them (\d+\.\d+) ms in \d+\.\d+ "
    r"before a submission sent under 1 ms before the list ahead of it ended or after; "
    r"\d+\.\d+ were sent before that, by \d+\.\d+ ms on average and \d+\.\d+ at most"
)


@dataclass
class Cohort:
    end: int
    frames: int
    hits: int
    hit_wait_ms: float
    hit_draws: int
    per_frame: dict
    seconds: float
    samples: int
    sample_seconds: float
    integrals: dict


def utc(s):
    t = datetime.fromisoformat(s)
    if not t.tzinfo:
        raise ValueError("need a UTC offset in GPM times")
    return t.astimezone(timezone.utc).replace(tzinfo=None)


def counters(rows):
    out = []
    for row in rows:
        a, b = utc(row["begin"]), utc(row["end"])
        values = {key: float(row[key]) for key in GPM}
        if a >= b or (out and out[-1][1] > a) or not all(0 <= v <= 100 for v in values.values()):
            raise ValueError("invalid or overlapping GPM intervals")
        out.append((a, b, values))
    return out


def ready(w, line):
    prefix = READY + f"{w.frames} frames, by the waits put on their queue ahead of them: "
    if prefix not in line:
        raise ValueError("mismatched sent report")
    # The selected captures have exactly these two graphics wait classes.
    # Reject other classes, compute activity and censored rows instead of
    # treating any missing series as zero.
    rows = {}
    for entry in re.split(r"(?<= at most); ", line.partition(prefix)[2].strip()):
        match = ROW.fullmatch(entry)
        if not match:
            raise ValueError("invalid wait class row")
        key, total, late = match[1], float(match[2]), float(match[3])
        if key in rows or late > total or w.stretches.get(f"{SENT}, {key}") != total:
            raise ValueError("inconsistent wait class")
        rows[key] = (total, late)
    if (set(rows) != {COPY, FREE}
            or abs(sum(v[0] for v in rows.values()) - w.stretches[SENT]) > .001001):
        raise ValueError("missing or unsupported wait classes")
    return rows


def measurements(w, budget, unsent, stood):
    times = w.stretches
    if not {"between lists", "between lists: lists of one submission",
            "between lists: a submission not yet sent", SENT}.issubset(times):
        raise ValueError("required graphics gap categories absent or censored")
    rows = ready(w, stood)
    split = w.unsent
    gaps = times["between lists"]
    same = times["between lists: lists of one submission"]
    thin = split["Unsent in deferred translation"]
    copy, free = rows[COPY], rows[FREE]
    if (w.missed or w.compute or budget["frames"] != w.frames or budget["dropped"]
            or not all(v >= 0 for v in unsent.values()) or budget["draws"] < 0
            or unsent["frames"] != w.frames or unsent["gaps"] < unsent["other_gaps"]
            or abs(split["Unsent total"] - times["between lists: a submission not yet sent"]) > .000551
            or abs(gaps - same - times[SENT] - split["Unsent total"]) > .001551
            or any(k.startswith("between lists: when a submission was sent not read") for k in times)):
        raise ValueError("mismatched, incomplete or unsupported graphics report")
    maximum = sum(unsent[f"longest_{key}_ms"] for key in ("before", "thin", "rest", "other"))
    if abs(maximum - unsent["longest_ms"]) > .000251 or unsent["longest_thin_ms"] > (thin + .000051) * w.frames:
        raise ValueError("inconsistent longest gap")
    wait, inline, sleep = (budget["thin_" + k + "_us"] / (w.frames * 1000) for k in ("wait", "inline", "sleep"))
    if min(sleep, inline, wait - inline - sleep) < 0:
        raise ValueError("invalid CPU waiting time")
    return {
        "draws": budget["draws"] / w.frames,
        "cpu_wait": wait, "cpu_inline": inline, "cpu_sleep": sleep,
        "marked": w.graphics, "gaps": gaps, "inside": same,
        "unsent": split["Unsent total"], "unsent_deferred": thin,
        "unsent_before": split["Unsent before execute"],
        "unsent_rest": split["Unsent in remaining execute"],
        "unsent_other": split["Unsent without attribution"],
        "unsent_deferred_less_longest": thin - unsent["longest_thin_ms"] / w.frames,
        "age_rounding_scale": .016 * (unsent["gaps"] - unsent["other_gaps"]) / w.frames,
        # Sensitivity only. Assume the CPU and GPU cohorts were identical,
        # with no clock error and no uncounted time in the thin envelope.
        "model_sleep_min": max(0, thin - (wait - sleep)),
        "model_sleep_max": min(sleep, thin),
        "sent": times[SENT], "sent_copy": copy[0], "sent_free": free[0],
        "sent_copy_lead_ge_1": copy[0] - copy[1], "sent_free_lead_ge_1": free[0] - free[1],
    }


def join(lines, samples, threshold_us):
    _, windows = gpu.parse(lines)
    # Reuse the route parser, retaining ordered present sequences and anchors.
    play, = route.plays(lines)
    route.present_stats(play)
    markers = (PRESENT, BUDGET, gpu.UNSENT, gpu.CARD, READY)
    reports = [[l for l in lines if m in l] for m in markers]
    if any(len(group) != len(windows) for group in [*reports, play.windows]):
        raise ValueError("unpaired diagnostic windows")
    hitches = [(route.timestamp(l), stats.fields(l)) for l in lines if HITCH in l]
    rows = []
    for i, (prev, w) in enumerate(zip(windows, windows[1:]), 1):
        if prev.end < play.marks[0][0] or w.end > play.marks[5][0]:
            continue
        present, budget, unsent, card, stood = (group[i] for group in reports)
        ticks = [route.timestamp(line) for line in (present, budget, unsent, card, stood)]
        if (None in ticks or ticks != sorted(ticks) or ticks[3] != w.end
                or (ticks[-1] - ticks[0]).total_seconds() > .050):
            raise ValueError("stale or misordered reports")
        end, dropped, indirect, intervals = play.windows[i]
        b = stats.fields(budget)
        seconds = sum(intervals) / 1e6
        if (len(intervals) != w.frames or dropped or indirect or min(intervals) <= 0
                or end - len(intervals) < play.anchors[0][1] or end > play.anchors[-1][1]
                or abs(seconds - (w.end - prev.end).total_seconds()) > .050
                or sum(t > 33333 for t in intervals) != b["over_30hz"]):
            raise ValueError("mismatched or dropped presentation sequence")
        a = route.timestamp(reports[0][i - 1])
        hits = [h for stamp, h in hitches if a < stamp <= ticks[0]]
        slow = [t for t in intervals if t >= threshold_us]
        if (len(hits) != len(slow)
                or any(abs(h["dt_ms"] * 1000 - us) > 50.001 for h, us in zip(hits, slow))
                or sum(h["draws"] for h in hits) > b["draws"]
                or sum(h["thin_wait_ms"] - .050001 for h in hits) > b["thin_wait_us"] / 1000):
            raise ValueError("hitch log disagrees with presentation sequence or threshold")
        values = measurements(w, b, stats.fields(unsent.partition("longest_after=")[0]), stood)
        values["interval"] = seconds * 1000 / w.frames
        contained = [((y - x).total_seconds(), v) for x, y, v in samples if prev.end <= x and y <= w.end]
        coverage = sum(dt for dt, _ in contained)
        if coverage < .80 * seconds:
            raise ValueError("insufficient fully contained GPM samples")
        totals = {key: sum(dt * row[key] for dt, row in contained) for key in GPM}
        rows.append(Cohort(end, w.frames, len(hits), sum(h["thin_wait_ms"] for h in hits),
                           sum(h["draws"] for h in hits), values, seconds, len(contained), coverage, totals))
    if len(rows) < 3:
        raise ValueError("need at least three complete windows")
    return play, rows


def splits(lines, play):
    # This reporter uses a different clock and snapshots at calls. Never
    # assign these totals to individual graphics windows or individual gaps.
    log = [l for l in lines if "send as prepared (LARP_SEND_AS_PREPARED=1) last " in l]
    spans = [stats.fields(b) for a, b in zip(log, log[1:])
             if play.marks[0][0] <= route.timestamp(a) < route.timestamp(b) <= play.marks[5][0]]
    if not spans:
        return None
    if any(s["order_violations"] or s["sent_with_unsent_dependency"] or s["unmatched"] for s in spans):
        raise ValueError("send preparation reported ordering or matching errors")
    total = sum(s["frames"] for s in spans)
    if total <= 0:
        raise ValueError("missing split frame count")

    def weighted(key):
        return round(sum(s[key] * s["frames"] for s in spans) / total, 4)

    return {
        "windows": len(spans), "frames": int(total), "calls": int(sum(s["calls"] for s in spans)),
        "split_calls": int(sum(s["split_calls"] for s in spans)),
        "early_groups_per_frame": weighted("sent_early_per_frame"),
        "plan_check_ms_per_frame": weighted("plan_check_ms_per_frame"),
    }


def summarize(rows):
    frames = sum(w.frames for w in rows)
    count = sum(w.hits for w in rows)
    hit_wait = sum(w.hit_wait_ms for w in rows)
    hit_draws = sum(w.hit_draws for w in rows)
    coverage = sum(w.sample_seconds for w in rows)
    per = {k: sum(w.frames * w.per_frame[k] for w in rows) / frames for k in rows[0].per_frame}
    bounds = [min(w.per_frame["draws"] for w in rows), max(w.per_frame["draws"] for w in rows)]
    return {
        "end_ids": [w.end for w in rows], "frames": frames, "hit_frames": count,
        "draws_per_frame_range": [round(v, 2) for v in bounds],
        "hit_cpu_wait_ms": round(hit_wait / count, 4) if count else None,
        "other_cpu_wait_ms": round((per["cpu_wait"] * frames - hit_wait) / (frames - count), 4)
        if frames != count else None,
        "hit_draws": round(hit_draws / count, 2) if count else None,
        "other_draws": round((per["draws"] * frames - hit_draws) / (frames - count), 2)
        if frames != count else None,
        "per_frame_ms_except_draws": {k: round(v, 5) for k, v in per.items()},
        "gpm_samples": sum(w.samples for w in rows),
        "gpm_coverage": round(coverage / sum(w.seconds for w in rows), 5),
        "gpm_percent": {k: round(sum(w.integrals[k] for w in rows) / coverage, 4) for k in GPM},
    }


def study(folder, threshold_us):
    if (folder / "INVALID.txt").exists():
        raise ValueError(f"run marked invalid: {folder}")
    with (folder / "gpm.csv").open(encoding="utf-8-sig", newline="") as f:
        samples = counters(csv.DictReader(f))
    lines = (folder / "launcher.log").read_text(encoding="utf-8", errors="replace").splitlines()
    play, rows = join(lines, samples, threshold_us)
    ranked = sorted(rows, key=lambda row: row.per_frame["draws"])
    n = len(rows) // 3
    return {"build": play.build, "threshold_us": threshold_us, "all": summarize(rows),
            "sendprep_separate_windows": splits(lines, play),
            "fewest_draws": summarize(ranked[:n]), "middle": summarize(ranked[n:-n]),
            "most_draws": summarize(ranked[-n:])}


def ordered_groups(groups, busy_until, proof_at=None, guard_cost=0):
    """Toy schedule. Each tuple is (ready, CPU prep, GPU duration, fence ready).

    Same groups and same order on both paths. Without a complete dependency
    proof, the CPU waits for all translations. With a proof, the first group
    can start preparation once it is ready. All times are in ms.
    """
    if not groups or any(len(group) != 4 for group in groups):
        raise ValueError("expected one or more complete groups")
    times = [busy_until, guard_cost, *(t for group in groups for t in group)]
    if proof_at is not None:
        times.append(proof_at)
    if not all(isfinite(t) and t >= 0 for t in times):
        raise ValueError("invalid scheduling input")
    drain = max(group[0] for group in groups)
    cpu = drain if proof_at is None else max(groups[0][0], proof_at) + guard_cost
    tail = busy_until
    rows = []
    for ready_at, prep, work, fence in groups:
        cpu = max(cpu, ready_at) + prep
        start = max(tail, cpu, fence)
        rows.append(dict(send=cpu, start=start, end=start + work, unsent=max(0, cpu - tail),
                         sent=start - max(tail, cpu)))
        tail = start + work
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--threshold-us", type=int, default=33000)
    args = parser.parse_args()
    print(json.dumps(study(args.folder, args.threshold_us), indent=2, allow_nan=False))
