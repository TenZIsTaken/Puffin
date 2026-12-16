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
RECORDS = "draw records candidates, PSOs, reservations, fallbacks, publications (LARP_DRAW_RECORDS)"
RAW = ("raw draw records PSOs, ready, fallback, projected views, omitted changes, PSO changes, "
       "resume savings, resume costs")
PAGES = "draw record page totals including tentative reservations (LARP_DRAW_RECORDS)"
FENCE = "copy-only staging arena reuse (LARP_STAGING_COPY_FENCE)"
RECORD_FIELDS = {
    RECORDS: "candidates psos reservations fallbacks publications",
    RAW: "raw_psos ready raw_fallback projected_views omitted_changes pso_changes resume_savings resume_costs",
}
PAGE_FIELDS = ("charged peak making retiring created reused freed at_limit under_pressure make_failed list_full "
               "storage_failed").split()
PILOT_COMPILER = "581bf7cbe198bef308aa074feba4fb1448b39a87a08f6e1c1fd13d6b121d2460"
PAGES_COMPILER = "c79b0b6f5133f13d6911880b07cc0e89118caca18af2b9075f04ec3256229269"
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


def record_profile(meta, report, expected, prepared, settings):
    """Check each unscored campaign against its own verified full after.json."""
    import translation_history_audit as history
    mode, targets = v.draw_records(expected.get(history.RECORDS))
    cohort = v.fingerprint(sorted(targets))
    sizes = [1, 1, 1, 3, 6] if cohort == history.PILOT_PAIRS else [1, 2, 9]
    shader = {k: x for k, x in expected.items() if k != history.RECORDS}
    pages = mode == "pages"
    cohorts = (history.PILOT_PAIRS,) if pages else (history.PILOT_MESHES, history.PILOT_PAIRS)
    require(mode != "inline" and cohort in cohorts
            and v.fingerprint(shader) == (PAGES_COMPILER if pages else PILOT_COMPILER),
            "wrong draw record pilot")
    raw = mode in v.RAW_RECORD_MODES
    prep = meta["prepared"]
    manifest = prepared["manifest"]
    extra = prepared["supplemental"]
    require(prepared["score"] is False and prepared["launch_eligible"] is True
            and manifest["entries"] == prep["entries"] == 87868
            and prep["accepted"] == prepared["accepted"] == 90550
            and v.HEX.fullmatch(prep["receipt"])
            and all(manifest[k] == prep[k] and v.HEX.fullmatch(prep[k]) for k in ("identity", "sha256"))
            and extra["mode"] == mode and extra["switches_sha256"] == v.fingerprint(expected)
            and extra["states_sha256"] == history.PILOT_STATES and v.HEX.fullmatch(extra["blake3"])
            and extra["candidates"] == extra["record"] == 12 and extra["raw"] == (12 if raw else 0)
            and extra["count"] == extra["record"] + extra["raw"]
            and extra["by_mesh"].keys() == targets
            and sorted(row["record"] for row in extra["by_mesh"].values()) == sizes
            and all(row["raw"] == (row["record"] if raw else 0) for row in extra["by_mesh"].values()),
            "missing or mismatched verified history")
    stage = v.windows(meta["command"][0]).parent
    env = meta["env"]
    local = v.windows(env["LARP_INPUT_SCRIPT"]).parent
    flags = dict(settings, STAGING_COPY_FENCE="1", PROMOTED_PROGRAM="1", PREFIX_TIMES="1",
                 FULLSCREEN_AFTER="pan+120", COPY_REPLAY_AFTER="pan+300",
                 FULLSCREEN_TWIN=meta["grading"]["trial"], FULLSCREEN_CAPTURE=str(local / "grade.fsprobe"),
                 COPY_REPLAY_CAPTURE=str(local / "copies.vku"), STREAM_TRACE=str(local / "stream.bin"),
                 CACHE_DIR=str(stage.parent / "cache-B"))
    paths = {"LARP_" + k for k in (*v.ASSETS, *v.LOCAL, "GAME_DIR")}
    campaign = "render05" if pages else "render04"
    if pages:
        flags.update(STREAM_UNIFIED="high_water", WATER_ELIGIBILITY="1")
        require(meta["grading"]["original_sha256"] == "3f8f6d98b5080bb337212e0bde2cf40dd069fbb05be940c1905b0864f3c0258c"
                and meta["grading"]["trial_sha256"] == "d19bd15493e848942477799f91ff90e70df2492ec2e47ab87d59b4b3e2be0faa"
                and v.windows(flags["FULLSCREEN_TWIN"]).parts[-3:-1] == ("trial-cbv", "shader-replace"),
                "unrecognized grade pair")
    require(stage.name == "stage" and stage.parent.name == campaign
            and v.windows(prep["path"]) == stage.parent / "prepare-full-B"
            and v.windows(flags["FULLSCREEN_TWIN"]).name == "7c649c422f6208e4.pixel.dxil"
            and {k: value for k, value in env.items() if k not in paths}
            == {**{"LARP_" + k: x for k, x in flags.items()}, **expected},
            f"unexpected {campaign} diagnostic configuration")
    grade = report["grading"]
    require(grade["draw"]["kind"] in ("direct", "indexed") and grade["draw"]["args"][:2] == [3, 1]
            and grade["size"] == [2560, 1440] and grade["capture_digests_verified"] is True
            and grade["target_changed"] is True, "missing v2 grading evidence")
    if pages:
        draw = grade["draw"]
        receipt = grade.get("recording") or {}
        require(draw["kind"] == "direct" and draw["args"] == [3, 1, 3, 0]
                and draw.get("topology") == 5 and draw.get("vertex_capacity", 0) >= 6
                and receipt.get("submissions") == 1 and receipt.get("list", 0) > 0
                and v.HEX.fullmatch(receipt.get("inventory_blake3", "")),
                "missing verified original strip submission")


def check_warm(lines, first, report):
    loaded = v.one(lines, "pipeline warm manifest:")
    require('pipeline warm manifest: loaded,' in loaded and ' entries=87868 file="current" mode=On ' in loaded,
            "wrong warm manifest")
    prior = stamp(loaded.split()[0])
    points = [line for line in lines if "cache reuse checkpoint=" in line]
    require(len(points) == 2, "missing warm checkpoints")
    for label, line in zip(("startup", "render phases"), points):
        now = stamp(line.split()[0])
        stats = v.complete_report(line, (*v.COLD, "shader_hits", "loaded_with_blob"))
        require(prior < now < first and f'checkpoint="{label}"' in line and stats
                and stats == report["cache"][label] and stats["shader_hits"] > 0 and stats["loaded_with_blob"] > 0
                and all(stats[k] == 0 for k in v.COLD), "cold or mismatched cache checkpoint")
        prior = now
    require(not any("draw record PSO refused" in line or "disabling draw records" in line for line in lines),
            "draw record PSO unavailable")


def route(root, *, records=None):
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
    if records is None:
        require(all(meta["env"].get("LARP_" + key) == val for key, val in settings.items())
                and v.SWITCHES.keys().isdisjoint(meta["env"])
                and "LARP_DRAW_RECORDS" not in meta["env"] and "LARP_STAGING_COPY_FENCE" not in meta["env"],
                "unexpected diagnostic configuration")
    else:
        record_profile(meta, report, *records, settings)
    require(meta["script"] == ledger["files"]["input.txt"] == v.digest(Path(__file__).with_name("translation_waterfront.txt"))
            and meta["bindings"] == ledger["files"]["bindings.ini"], "unexpected route inputs")
    lines = (root / "launcher.log").read_text(encoding="utf-8-sig").splitlines()
    first, last = v.check_route(lines, (root / "input.txt").read_text(encoding="utf-8-sig"))
    if records is not None:
        check_warm(lines, first, report)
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


def record_fields(label, tail):
    if label in RECORD_FIELDS:
        keys = RECORD_FIELDS[label].split()
        pattern = r"counts=\[" + ", ".join([r"(\d+)"] * len(keys)) + r"\]"
    elif label == FENCE:
        keys = ["copied", "finished", "early_rewinds"]
        pattern = r"copied=(\d+) finished=(\d+) early_rewinds=(\d+)"
    elif label == PAGES:
        top = "page_bytes limit_bytes idle_bytes held_bytes peak_charged_bytes".split()
        keys = top + PAGE_FIELDS
        pattern = (" ".join(k + r"=(\d+)" for k in top) + r" pages=Counts \{ "
                   + ", ".join(k + r": (\d+)" for k in PAGE_FIELDS) + r" \}")
    else:
        raise ValueError("unknown record label")
    match = re.fullmatch(pattern, tail.strip())
    require(match, f"incomplete record telemetry: {label}")
    row = dict(zip(keys, map(int, match.groups())))
    require(max(row.values()) < 1 << 64, "counter overflow")
    if label == PAGES:
        page = 64 << 10
        require(row["page_bytes"] == page and row["limit_bytes"] == 16 << 20
                and row["idle_bytes"] <= 4 << 20 and row["idle_bytes"] % page == 0
                and row["charged"] <= row["peak"] <= 256 and row["peak_charged_bytes"] == page * row["peak"]
                and row["charged"] == row["created"] - row["freed"] + row["making"]
                and row["held_bytes"] + row["idle_bytes"] ==
                page * (row["charged"] - row["making"] - row["retiring"]), "inconsistent record pages")
    return row


def record_windows(lines, first, last, play, report, mode, detail):
    """Join page/record samples to presents and copy-only reuse to staging.

    Reports must cover every in-route transaction, including zero activity.
    Snapshot counters are never added as though each row were a delta.
    """
    raw = mode in v.RAW_RECORD_MODES
    labels = (PAGES, RAW, RECORDS)
    groups = samples(lines, play.windows, first, last)
    windows = iter(play.windows)
    current, draws = None, []
    bank = False
    for line in lines:
        if PRESENT in line:
            require(current is None, "missing draw record transaction")
            current = Sample(stamp(line.split()[0]), None, dict(frames=len(next(windows)[3])))
        label = next((key for key in (PAGES, RAW, RECORDS, FENCE) if key in line), None)
        if label:
            at = stamp(line.split()[0])
            row = record_fields(label, line.split(label, 1)[1])
            if first <= at <= last:
                groups[label].append((at, row))
            if label == FENCE:
                continue
            require(current is not None and 0 <= (at-current.first).total_seconds() < .25
                    and (current.last is None or at >= current.last), "orphaned record row")
            if label == PAGES:
                require(current.last is None, "duplicate or late page report")
                bank = True
            elif label == RAW:
                require((current.last is not None) == bank and "ready" not in current.fields,
                        "missing page or duplicate raw report")
                require(raw or not any(row.values()), "unexpected raw projection")
                current.fields.update(row)
            else:
                require("ready" in current.fields, "missing raw report")
                current.fields.update(row)
            current.last = at
            if label == RECORDS:
                draws.append(current)
                current = None
    require(current is None and next(windows, None) is None, "truncated draw record transaction")
    for label in (*labels, FENCE):
        require(len(groups[label]) == report["route_report_counts"][label] > 1, f"missing coverage: {label}")

    def snapshots(label, cumulative):
        rows = groups[label]
        for key in cumulative:
            values = [row[key] for _, row in rows]
            require(values == sorted(values), f"decreasing {key} in {label}")
        return dict(source=label, samples=[dict(utc=at.isoformat(), **r) for at, r in rows],
                    delta={k: rows[-1][1][k] - rows[0][1][k] for k in cumulative})

    pages = snapshots(PAGES, ("peak", *PAGE_FIELDS[4:]))
    pages["notes"] = "Charged includes tentative reservations. These pages are already counted in Pool::Bind."
    fence = snapshots(FENCE, ("copied", "finished"))
    staging = [(t, row) for t, row in groups[REGIONS] if first <= t <= last]
    rewinds = bundle({REGIONS: staging, FENCE: groups[FENCE]}, REGIONS, FENCE)
    for row in rewinds:
        require(row.fields["copied"] > 0, "inactive copy frontier")
        row.fields = {key: row.fields[key] for key in ("frames", "early_rewinds")}
    fence["reuse"] = summary(rewinds, first, last, detail)
    fence["notes"] = "Early rewinds count arena reuse. Copied and finished are asynchronous frontier snapshots."

    records = summary(draws, first, last, detail)
    totals = records["totals"]
    require(totals["publications"] > 0 and totals["reservations"] > 0, "no published shared records")
    records.update(mode=mode, source=(PRESENT, RAW, RECORDS), reserved_bytes=totals["reservations"] * 256)
    if raw:
        ready, views = totals["ready"], totals["projected_views"]
        require(ready > 0 and views > 0, "no projected draw support")
        records["ready_fraction"] = ready / (ready + totals["raw_fallback"])
        records["net_srv_setters"] = totals["omitted_changes"] + totals["resume_savings"] - totals["resume_costs"]
        records["notes"] = [
            "Net compares the same graphics root against publishing the resolved SRVs. Negative means extra calls.",
            "PSO changes include ordinary transitions. Recorder counters can straddle an interval boundary.",
            "Counts refer to recording activity. They do not establish GPU execution, fidelity or speed."
        ]
    return dict(draw_records=records, record_pages=pages, copy_fence=fence)


def _analyze(root, detail, records=None):
    lines, first, last, play, report, sha = route(root, records=records)
    data = summarize(lines, first, last, play.windows, detail)
    enabled = v.load(root / "run.json")["env"].get("LARP_PROMOTED_PROGRAM") == "1"
    require(("promoted_srvs" in data) == enabled, "promoted SRV setting and evidence disagree")
    present_count = play.anchors[-1][1] - play.anchors[0][1]
    data["route"] = dict(start=first.isoformat(), stop=last.isoformat(), present_intervals=present_count,
                         mouse=report["mouse"], profile=report["profile"], launcher_sha256=sha)
    data["pressure"] = report["telemetry"]
    data["stream_worker_unavailable"] = any("LARP_STREAM_CLOSE worker unavailable" in line for line in lines)
    if records is not None:
        expected, prepared = records
        extra = prepared["supplemental"]
        data["profile"] = dict(switches=expected, manifest=prepared["manifest"]["identity"], supplemental=extra)
        data.update(record_windows(lines, first, last, play, report, extra["mode"], detail))
    require(not (root / "INVALID.txt").exists(), "invalidated diagnostic")
    return dict(score=False, run=root.name,
                scope="Instrumented discovery only. Complete UTC report windows per source, independent clocks. "
                      "Gauges use all in-route snapshots. Thread-local counters can straddle boundaries.", **data)


def analyze(root, detail=False):
    return _analyze(root, detail)


def analyze_records(root, expected_switches, prepared, *, detail=False):
    """Require a frozen B plan and independently verified full after.json."""
    return _analyze(root, detail, (expected_switches, prepared))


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
