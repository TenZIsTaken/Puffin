"""Summarize a finalized, unscored Windows waterfront discovery run, without extrapolating partial windows."""

import argparse
from collections import defaultdict
from dataclasses import dataclass
from datetime import datetime
import json
import math
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_variants as v
from translation_variants import require, stamp
from translation_route import measure, plays


BIND = "stage binding programs per frame"
DENSE = "dense transient program per frame"
CARD = "the card's time by what ran (LARP_CARD_TIMES)"
THIN = "deferred setter plans over 120 frames (LARP_THIN_PLANS)"
DEPS = "deferred dependency plans"
CLOSE = "submission title close totals"
STREAM = "submission streamed title closes"
REGIONS = "sharded staging regions"
PACKED = "the fed graphics heap's sharded gaps (LARP_CARD_TIMES)"
TRIM = "mip read pool idle trimming"
CACHE = "shader and mip caches"
PRESENT = "present interval sequence"
PROJECTION = "promoted SRV projection per frame"
BACKING = 16 << 20
GAUGES = ("live_bytes", "peak_bytes", "compiled_total", "backings", "busy_bytes")
FIELDS = {
    PROJECTION: "stages fallback failed rows fed staged bundles reused compiled_total live_bytes peak_bytes",
    BIND: "selected prior fallback words patches bindings setters live_bytes peak_bytes compiled_total",
    DENSE: "built eligible_prior entries",
    THIN: "runs setters planned fused misses compiled",
    DEPS: "hits compiled rejected cold covered refreshes declarations planned inputs prior_frame stale",
    CLOSE: "frames requested titles appended pooled batches inline_us pool_us late_heap_pairs",
    STREAM: "frames worker declined reclaimed worker_us wait_us synchronous_us",
    REGIONS: "frames cuts bytes installed fallback fallback_bytes backings busy_bytes",
    TRIM: "ticks trimmed_bytes protected_classes",
    CACHE: "containers source_mb translations translated_mb idle_reads_mb hits misses released_reads_mb",
}
LABEL = re.compile("|".join(map(re.escape, (*FIELDS, CARD, PACKED, PRESENT))))
SOURCES = ("launcher.log", "run.json", "discovery.json", "exit.json", "pid",
           "monitor.jsonl", "guard.jsonl", "input.txt", "bindings.ini")


def pan_windows(lines, env):
    """Resolve delayed probes using the queue clock sampled at the first stick mark."""
    names = ("LARP_FULLSCREEN_AFTER", "LARP_COPY_REPLAY_AFTER")
    values = [env.get(k, "") for k in names]
    require(all(re.fullmatch(r"pan\+[1-9][0-9]*", val) for val in values), "expected pan-relative windows")
    row = v.one(lines, "capture window anchored to scripted pan")
    m = re.search(r"capture window anchored to scripted pan metered=(\d+) queue=(\d+)$", row)
    anchors = [(s, v.ANCHOR.search(s)) for s in lines if "input script: right stick anchor" in s]
    require(m and len(anchors) == 6 and all(a for _, a in anchors), "missing or malformed pan evidence")
    first, anchor = anchors[0]
    require(int(m[1]) == int(anchor[2]) > 0 and 0 <= (stamp(row.split()[0])-stamp(first.split()[0])).total_seconds() <= .5,
            "different first pan")
    queue = int(m[2])
    grade, copy = [queue + int(s[4:]) for s in values]
    require(queue > 0 and grade + 64 < copy and copy + 64 < 2**64, "unsafe probe windows")
    return grade, copy, stamp(anchors[1][0].split()[0])


def route(root):
    """Require the private runner's verdict as well as checking the route independently."""
    require(not (root / "INVALID.txt").exists(), "invalidated diagnostic (INVALID.txt)")
    ledger = v.load(root / "telemetry-sha256.json")
    require(ledger["score"] is False and "INVALID.txt" not in ledger["files"], "invalidated or scored inventory")
    for name in SOURCES:
        require(v.digest(root / name) == ledger["files"].get(name), f"missing or changed evidence: {name}")
    meta = v.load(root / "run.json")
    report = v.load(root / "discovery.json")
    require(meta["kind"] == "discovery" and meta["score"] is report["score"] is False
            and meta["arm"] == "runtime-diagnostic", "require unscored runtime discovery")
    require(v.load(root / "exit.json") == dict(status=0, marks=6), "unclean diagnostic exit")
    v.runner_identity(root, meta)
    settings = dict(v.PROFILE, FRAME_PROGRAM="1", HEAP_PACKED="1", STAGING_REGIONS="1", STREAM_CLOSE="1",
                    OBJECT_DELTAS="1", CARD_TIMES="lists", SUBMIT_TIMINGS="1", MEM_LOG="1", IDLE_READ_TRIM="1")
    require(all(meta["env"].get("LARP_" + key) == val for key, val in settings.items())
            and v.SWITCHES.keys().isdisjoint(meta["env"]), "unexpected diagnostic configuration")
    require(meta["script"] == ledger["files"]["input.txt"] == v.digest(Path(__file__).with_name("translation_waterfront.txt"))
            and meta["bindings"] == ledger["files"]["bindings.ini"], "unexpected route inputs")
    lines = (root / "launcher.log").read_text(encoding="utf-8-sig").splitlines()
    first, last = v.check_route(lines, (root / "input.txt").read_text(encoding="utf-8-sig"))
    if any(meta["env"].get(k, "").startswith("pan+") for k in ("LARP_FULLSCREEN_AFTER", "LARP_COPY_REPLAY_AFTER")):
        grade, copy, end = pan_windows(lines, meta["env"])
        recorded, saved, copied = [stamp(v.one(lines, tag).split()[0]) for tag in (
            "fullscreen inventory recorded before original draw", "fullscreen inventory saved, replay remains disabled",
            "copy replay inventory saved")]
        require(first < recorded <= saved < copied < end and grade <= report["grading"]["presents_at_record"] < copy
                and report["copy"]["first_frame"] == copy and report["copy"]["frames"] == 64,
                "captures outside the first pan")
    play, = plays(lines)
    stats = measure(play)
    for key in ("Covered drops", "Covered indirect skips", "Drops in full windows", "Drops at boundaries"):
        require(stats.get(key) == 0, f"missing or nonzero {key}")
    require(play.build == meta["build"] and v.check_mouse_activity(lines) == report["mouse"]
            and (stamp(report["start"]), stamp(report["stop"])) == (first, last), "route receipt mismatch")
    require(v.runner_guard(root, first, last) == report["profile"] == meta["profile"], "runner profile mismatch")
    monitors = [json.loads(s) for s in (root / "monitor.jsonl").read_text().splitlines()]
    for (t, windows), (until, _) in zip(monitors, monitors[1:]):
        if stamp(t) <= last and stamp(until) > first:
            require(len(windows) == 1 and windows[0][0] > 0 and windows[0][1:] == [0, 0, 3840, 2160, True],
                    "lost 4K foreground")
    require(v.one(lines, "frame program selection").endswith("mask=15")
            and "using unpromoted bindings" in v.one(lines, "NVIDIA sun-tile guard active"),
            "missing program or device guard")
    require(report["grading"]["twin"]["exact"] is True, "grading twin not exact")
    for label, required in (("Object snapshot delta projections", r"\bconsistent=true\b"),
                            ("send as prepared (", r"\border_violations=0 sent_with_unsent_dependency=0\b")):
        rows = [s for s in lines if label in s and first <= stamp(s.split()[0]) <= last]
        require(rows and len(rows) == report["route_report_counts"][label] and all(re.search(required, s) for s in rows),
                f"missing or failed guard: {label}")
    require(all(report["telemetry"][kind]["samples"] > 0 and
                0 <= report["telemetry"][kind]["largest_gap_seconds"] < 2 for kind in ("gpu", "host")),
            "incomplete pressure telemetry")
    return lines, first, last, play, report, ledger["files"]["launcher.log"]


def rate(text):
    require(re.fullmatch(r"\d+(?:\.\d+)?(?:[eE][+-]?\d+)?", text) and math.isfinite(float(text)),
            "invalid per-frame value")
    return float(text)


def read_fields(label, tail):
    if label == CARD:
        match = re.match(r", per frame over (\d+) frames:", tail)
        require(match, "missing card frame count")
        return dict(frames=int(match[1]))
    if label == PACKED:
        match = re.findall(r"\bpacked_saved_cuts=(\S+)", tail)
        require(len(match) == 1 and tail.startswith(", per frame "), "invalid packed heap report")
        return dict(packed_saved_cuts=rate(match[0]))
    data = {}
    for pair in tail.split():
        key, value = pair.split("=", 1)
        require(key not in data, f"duplicate {key} in {label}")
        if label == CLOSE and key == "requested":
            require(value == "false", "unexpected parallel close")
            continue
        if label in (BIND, DENSE, PROJECTION) and key not in GAUGES:
            data[key] = rate(value)
        else:
            require(value.isdecimal(), f"invalid {key} in {label}")
            data[key] = int(value)
    expected = FIELDS[label].split()
    require(set(data) == set(expected) - {"requested"} and len(tail.split()) == len(expected),
            f"missing or extra field in {label}")
    return data


@dataclass
class Sample:
    first: datetime
    last: datetime
    fields: dict


def samples(lines, present_windows, first, last):
    """Check complete meter cycles, including holes where a whole transaction vanished.

    Meter::frame logs the fixed-step plans, then staging, then intervals_line,
    then cardzones. Use that order for coverage only. Each source retains its
    own report boundary and denominator.
    """
    groups = defaultdict(list)
    source = iter(present_windows)
    previous = pending_card = None
    plans = staged = 0
    for line in lines:
        label = LABEL.search(line)
        if not label:
            continue
        at = stamp(line.split()[0])
        name = label[0]
        if name == PRESENT:
            # host::intervals_line emits dependency/close rows only for len >= 2.
            end, _, _, intervals = next(source)
            frames = len(intervals)
            require(pending_card is None, "missing card transaction")
            if previous is not None and first <= previous and at <= last:
                require(staged == frames, "staging frame coverage mismatch")
                require(plans == end // 120 - (end - frames) // 120, "setter report coverage mismatch")
                pending_card = frames
            previous = at
            plans = staged = 0
            if frames < 2:
                continue
            fields = dict(frames=frames)
        else:
            fields = read_fields(name, line[label.end():])
            if name == THIN:
                plans += 1
            elif name == REGIONS:
                staged += fields["frames"]
            elif name == CARD and pending_card is not None:
                require(fields["frames"] == pending_card, "card frame coverage mismatch")
                pending_card = None
        require(not groups[name] or at > groups[name][-1][0], f"unordered {name}")
        groups[name].append((at, fields))
    require(pending_card is None, "missing final card transaction")
    return groups


def bundle(groups, *labels):
    """Keep a reporting transaction intact even if a route mark falls between its lines."""
    name = labels[0]
    require(all(len(groups[label]) == len(groups[name]) > 0 for label in labels), f"missing/duplicate reports: {labels}")
    result = []
    for rows in zip(*(groups[label] for label in labels)):
        times, fields = zip(*rows)
        require(list(times) == sorted(times) and (times[-1] - times[0]).total_seconds() < .25
                and (not result or times[0] > result[-1].last), f"unpaired {name}")
        sizes = [d["frames"] for d in fields if "frames" in d]
        if sizes:
            require(min(sizes) > 0 and len(set(sizes)) == 1, f"frame mismatch: {labels}")
        values = {k: value for row in fields for k, value in row.items()}
        if name == THIN:
            values.update(frames=120)
            require(values["fused"] <= values["planned"] <= values["setters"], "invalid setter subsets")
        elif name == REGIONS:
            require(values["installed"] <= values["cuts"] and values["backings"] <= 32
                    and values["busy_bytes"] <= values["backings"] * BACKING
                    and values["busy_bytes"] % (256 << 10) == 0, "invalid staging pressure")
        elif name == PRESENT and "pooled" in values:
            require(values["pooled"] == values["pool_us"] == values["batches"] == 0, "parallel close observed")
        result.append(Sample(times[0], times[-1], values))
    return result


def ratio(a, b):
    return a / b if b else None


def summary(rows, first, last, detail):
    """Rates stay rates. Sum interval counts and weight per-frame values by local frames."""
    full, partial = [], []
    for prev, row in zip(rows, rows[1:]):
        if prev.last >= last or row.first <= first:
            continue
        complete = first <= prev.first and row.last <= last
        target = full if complete else partial
        target.append(dict(begin=prev.first.isoformat(), end=row.last.isoformat(), **row.fields))
    require(full, "no complete report windows")
    frames = sum(r["frames"] for r in full)
    totals, rates, gauges = {}, {}, {}
    for key, value in rows[0].fields.items():
        if key == "frames" or key in GAUGES:
            continue
        if isinstance(value, float):
            rates[key] = math.fsum(r[key] * r["frames"] for r in full) / frames
        else:
            totals[key] = sum(r[key] for r in full)
            rates[key] = totals[key] / frames
    observed = [r.fields for r in rows if first <= r.first and r.last <= last]
    for key in GAUGES:
        if key not in observed[0]:
            continue
        column = [r[key] for r in observed]
        if key in ("compiled_total", "peak_bytes"):
            require(column == sorted(column), f"decreasing {key}")
        gauges[key] = dict(first=column[0], last=column[-1], min=min(column), max=max(column))
    output = dict(full_windows=len(full), frames=frames, begin=full[0]["begin"], end=full[-1]["end"],
                  uncovered_start_s=(stamp(full[0]["begin"]) - first).total_seconds(),
                  uncovered_end_s=(last - stamp(full[-1]["end"])).total_seconds(),
                  excluded_partial_windows=partial, totals=totals, per_frame=rates)
    if gauges:
        output["gauges"] = gauges
    if detail:
        output["windows"] = full
    return output


def reads(rows, first, last):
    """Idle trim and released counters overlap. Both are cumulative since startup."""
    inside = [r for r in rows if first <= r.first and r.last <= last]
    require(len(inside) >= 2, "fewer than two paired idle-read samples")
    changes = {}
    for key in ("ticks", "trimmed_bytes", "protected_classes", "hits", "misses", "released_reads_mb"):
        series = [r.fields[key] for r in inside]
        require(series == sorted(series), f"decreasing {key}")
        changes[key] = series[-1] - series[0]
    return dict(source=[TRIM, CACHE], samples=[dict(utc=r.first.isoformat(), **r.fields) for r in inside],
                uncovered_start_s=(inside[0].first - first).total_seconds(),
                uncovered_end_s=(last - inside[-1].last).total_seconds(),
                delta=changes, hit_fraction=ratio(changes["hits"], changes["hits"] + changes["misses"]),
                units="All _mb counters are truncated MiB. trimmed_bytes is included in released_reads_mb.")


def summarize(lines, first, last, present_windows, detail=False):
    groups = samples(lines, present_windows, first, last)

    def aggregate(*labels):
        result = summary(bundle(groups, *labels), first, last, detail)
        result["source"] = labels
        return result

    card = aggregate(CARD, BIND, DENSE)
    r = card["per_frame"]
    card["fractions"] = dict(selected=ratio(r["selected"], r["selected"] + r["fallback"]),
                             prior_of_selected=ratio(r["prior"], r["selected"]),
                             eligible_prior_of_built=ratio(r["eligible_prior"], r["built"]))
    counts = card["gauges"]["compiled_total"]
    card["compiled_in_full_windows"] = counts["last"] - counts["first"]

    setters = aggregate(THIN)
    t = setters["totals"]
    setters["fractions"] = dict(planned_of_setters=ratio(t["planned"], t["setters"]),
                                fused_of_setters=ratio(t["fused"], t["setters"]),
                                misses_of_runs=ratio(t["misses"], t["runs"]))

    submit = aggregate(PRESENT, DEPS, CLOSE, STREAM)
    t = submit["totals"]
    attempts = t["worker"] + t["declined"] + t["reclaimed"]
    submit["fractions"] = dict(covered_of_inputs=ratio(t["covered"], t["inputs"]),
                               prior_frame_of_hits=ratio(t["prior_frame"], t["hits"]),
                               worker_of_streamed=ratio(t["worker"], attempts),
                               declined_of_streamed=ratio(t["declined"], attempts),
                               reclaimed_of_streamed=ratio(t["reclaimed"], attempts))
    submit["notes"] = [
        "Dependency refreshes and declarations are bind-time opportunities. stale counts consumer fallbacks.",
        "The stream covers eligible title closes only. inline_us includes dispatch, synchronous closes and joins.",
        "worker_us, synchronous_us and wait_us can overlap other timers. Do not add them to inline_us.",
    ]

    staging = aggregate(REGIONS, PACKED)
    t = staging["totals"]
    staging["fractions"] = dict(shared_of_eligible_cuts=ratio(t["cuts"], t["cuts"] + t["fallback"]),
                                shared_of_eligible_bytes=ratio(t["bytes"], t["bytes"] + t["fallback_bytes"]))
    staging["max_observed_backing_bytes"] = staging["gauges"]["backings"]["max"] * BACKING
    staging["notes"] = [
        "backings and busy_bytes sample reserved backing count and occupied regions, excluding ordinary fallback.",
        "packed_saved_cuts is a per-frame rate. It does not measure a byte saving or queue copies avoided.",
    ]
    result = dict(card=card, deferred_setters=setters, submission=submit, staging=staging,
                  idle_reads=reads(bundle(groups, TRIM, CACHE), first, last))
    if groups.get(PROJECTION):
        # Promoted SRVs use times.len() from the interval report. The card
        # and the fixed 120-frame deferred-list counters use different clocks.
        projection = aggregate(PRESENT, PROJECTION)
        p = projection["per_frame"]
        projection["fractions"] = dict(
            attempted=ratio(p["stages"], p["stages"] + p["fallback"]),
            row_reuse=ratio(p["fed"] + p["staged"], p["rows"]),
            bundle_reuse=ratio(p["reused"], p["bundles"]))
        projection["notes"] = [
            "Rows still require coherent descriptor reads. A hit avoids some resolution work only.",
            "Rates are rounded per window and sharded counters can straddle the boundary.",
            "Fallback counts admission declines. Failed counts attempts where binding failed.",
        ]
        result["promoted_srvs"] = projection
    return result


def analyze(root, detail=False):
    lines, first, last, play, report, sha = route(root)
    data = summarize(lines, first, last, play.windows, detail)
    enabled = v.load(root / "run.json")["env"].get("LARP_PROMOTED_PROGRAM") == "1"
    require(("promoted_srvs" in data) == enabled, "promoted SRV setting and evidence disagree")
    present_count = play.anchors[-1][1] - play.anchors[0][1]
    data["route"] = dict(start=first.isoformat(), stop=last.isoformat(), present_intervals=present_count,
                         mouse=report["mouse"], profile=report["profile"], launcher_sha256=sha)
    data["pressure"] = report["telemetry"]
    data["stream_worker_unavailable"] = any("LARP_STREAM_CLOSE worker unavailable" in line for line in lines)
    require(not (root / "INVALID.txt").exists(), "invalidated diagnostic")
    return dict(score=False, run=root.name,
                scope="Instrumented discovery only. Complete UTC report windows per source, independent clocks. "
                      "Gauges use all in-route snapshots. Thread-local counters can straddle boundaries.", **data)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("--windows", action="store_true", help="include full windows in source units")
    args = parser.parse_args()
    try:
        result = analyze(args.run, args.windows)
        print(json.dumps(result, indent=2, allow_nan=False))
    except (ValueError, TypeError, OSError, KeyError, IndexError, StopIteration, AttributeError) as error:
        parser.error(f"unusable discovery: {error}")


if __name__ == "__main__":
    main()
