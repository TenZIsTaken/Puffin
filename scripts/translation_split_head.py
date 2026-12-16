"""Classify sampled graphics split delays between two interior route reports.

The split counter advances at the proof, not when delayed GPU results print.
Restrict the study to calls strictly after an opening counter snapshot and
through a closing one. Only the snapshot membership is asserted. Neither
timestamp polling nor waiting establishes whether an earlier submit is legal.
"""
from collections import Counter
import argparse
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_focus as focus
import translation_prefix_replay as prefix
import translation_variants as v
from translation_variants import require, stamp


def interior(lines, start, stop):
    require(start < stop, "empty route")
    calls, reports = prefix.parse(lines)
    times = [stamp(row.split()[0]) for row in lines
             if prefix.LABEL + "coverage v1 " in row]
    require(len(times) == len(reports) and all(a < b for a, b in zip(times, times[1:])),
            "missing or reversed coverage clocks")
    window = [(t, r) for t, r in zip(times, reports) if start < t < stop]
    require(len(window) >= 2, "no complete interior interval")
    (a, first), (b, last) = window[0], window[-1]
    lo = first["totals"]["live_splits"]
    hi = last["totals"]["live_splits"]
    selected = [c for c in calls if lo < c.sequence <= hi]
    expected = last["deterministic_samples"] - first["deterministic_samples"]
    require(len(selected) <= expected, "extra sample in range")
    return selected, dict(after=lo, through=hi, opening=a.isoformat(), closing=b.isoformat(),
                          intervals=len(window)-1, live_splits=hi-lo,
                          deterministic_samples=expected, matched=len(selected),
                          unmatched=expected-len(selected))


def classify(calls, guard):
    """Separate readiness from waiting on legal proof and preparation.

    Use the first group of each sampled call only. Later groups cannot justify
    credit for an earlier send of the head. Preserve disjoint intervals within
    each call and report the union over all selected calls for each reason.
    """
    reasons = Counter()
    intervals = {k: [] for k in ("waiting_for_head", "ready_before_suffix", "both_ready_before_drain",
                                 "drain_to_proof", "proof_to_calibration")}
    flags = Counter()
    measured = []
    readiness = Counter()
    late = Counter()
    for t in calls:
        g = t.groups[0]
        row = next(prefix.prefixes(t, guard))
        reasons[row["coverage"]] += 1
        flags["has_queue_wait"] += int(any(x.waits for x in t.groups))
        flags["has_blocked_group"] += int(any(x.blocked for x in t.groups))
        flags["has_upper_bound"] += int(any(x.upper_bound for x in t.groups))
        head = row["prefix_ready_us"]
        suffix = max(t.entered, *(x.ready for x in t.groups[1:]))
        readiness["ready_at_entry" if head == t.entered else "later"] += 1
        late["head" if head > suffix else "suffix" if suffix > head else "tie"] += 1
        span = row["pre_send"]
        if span is None:
            continue
        measured.append(prefix.overlap(span, t.entered, g.before))
        cuts = [t.entered, head, max(head, suffix), t.drained, t.proof, g.before]
        for k, start, stop in zip(intervals, cuts, cuts[1:]):
            intervals[k].append(prefix.overlap(span, start, stop))
    return dict(calls=len(calls), coverage=dict(reasons), flags=dict(flags),
                latest_ready=dict(late), head_ready=dict(readiness), measured=len(measured),
                observed_union_us=prefix.union_us(measured) if measured else None,
                segments={key: dict(positive=sum(b > a for a, b in parts),
                                    union_us=prefix.union_us(parts) if parts else None)
                          for key, parts in intervals.items()})


def report(lines, start, stop):
    calls, scope = interior(lines, start, stop)
    exact = [c for c in calls if all(not (g.waits or g.blocked or g.upper_bound) for g in c.groups)]
    return dict(scope=scope, samples={
        str(guard): {k: classify(rows, guard) for k, rows in (("all", calls), ("unflagged", exact))}
        for guard in (0, 16, 64)
    }, limitations=[
        "Counters bound the observed calls at proof. GPU reports can arrive after the route.",
        "Only first-group gaps overlapping call entry through calibration are included.",
        "Unmarked work and unproven dependencies can occupy these spans.",
        "No extrapolation, speedup, legal cut or idle-time inference. Do not sum overlapping unions.",
    ])

def audit(folder, pin):
    ledger_file = folder/"telemetry-sha256.json"
    require(v.HEX.fullmatch(pin) and v.digest(ledger_file) == pin, "untrusted discovery seal")
    ledger = v.load(ledger_file)
    require(ledger["score"] is False and "INVALID.txt" not in ledger["files"]
            and not (folder/"INVALID.txt").exists(), "excluded diagnostic")
    for name in ("run.json", "input.txt", "launcher.log", "discovery.json", "exit.json",
                 "monitor.jsonl", "focus.json"):
        require(ledger["files"][name] == v.digest(folder/name), "changed discovery input")
    meta, result = v.load(folder/"run.json"), v.load(folder/"discovery.json")
    require(meta["kind"] == "discovery" and meta["arm"] == "runtime-diagnostic"
            and meta["score"] is result["score"] is False and meta["env"]["LARP_PREFIX_TIMES"] == "1"
            and meta["env"]["LARP_CARD_TIMES"] == "lists"
            and v.load(folder/"exit.json") == dict(status=0, marks=6), "unexpected discovery")
    lines = (folder/"launcher.log").read_text(encoding="utf-8-sig").splitlines()
    start, stop = v.check_route(lines, (folder/"input.txt").read_text(encoding="utf-8-sig"))
    require(stamp(result["start"]) == start and stamp(result["stop"]) == stop
            and v.check_mouse_activity(lines) == result["mouse"]
            and prefix.analyze(lines) == result["prefixes"], "discovery or input evidence mismatch")
    monitor = [json.loads(s) for s in (folder/"monitor.jsonl").read_text().splitlines()]
    focus.check(v.load(folder/"focus.json"), monitor, start, stop)
    return dict(telemetry_sha256=pin, score=False, **report(lines, start, stop))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--telemetry-sha256", required=True)
    opts = parser.parse_args()
    print(json.dumps(audit(opts.folder, opts.telemetry_sha256), indent=2, allow_nan=False))
