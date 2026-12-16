"""Compute packet counts at whole histogram boundaries, without a speed model.

Use only the launcher.log that supplied the run census. Optional timestamps
select reports whose current and previous summary timestamps both lie inside
the interval. Their merged chunks may cross either boundary. The absence of
unseen windows, fixed resource identities, safety and cost are not inferred.
"""
import argparse
from datetime import datetime, timezone
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_mesh_runs as audit
from translation_mesh_runs import require


def scope(stamp):
    t = datetime.fromisoformat(stamp.replace("Z", "+00:00"))
    require(t.tzinfo is not None, "timestamp without offset")
    return t.astimezone(timezone.utc)


def capacity(profile, index):
    """For qualifying runs, use full packets and one partial for a tail >=2."""
    k = profile["capacity"]
    runs = sum(profile["runs"][index:])
    rows = sum(profile["weighted"][index:])
    residues = [sum(col) for col in zip(*profile["tails"][index:])]
    require(sum(residues) == runs and not any(residues[k:]), "tail mismatch")
    full, rem = divmod(rows-sum(j*n for j,n in enumerate(residues)), k)
    require(full >= 0 and rem == 0, "packet totals")
    partial = sum(residues[2:])
    packets = full + partial
    covered = rows-residues[1]
    return dict(runs=runs, rows=rows, grouped_rows=covered, full=full, partial=partial,
                singles=residues[1], dispatch_reduction=covered-packets,
                full_only_reduction=full*(k-1), root_words=k*packets*profile["width"],
                padding=k*packets-covered)


def report(census, bounds=None):
    windows = census["windows"]
    if bounds is not None:
        a,b = map(scope, bounds)
        require(a < b, "reversed interval")
        windows = [w for prev,w in zip(windows, windows[1:])
                   if a <= scope(prev["utc"]) <= scope(w["utc"]) <= b]
    require(windows, "no whole reporting windows")
    calls = sum(w["calls"] for w in windows)
    accepted = sum(w["accepted"] for w in windows)
    strata = {}
    totals = {}
    for pair in audit.PILOT:
        p = audit.combine([w["by_pair"][pair] for w in windows if pair in w["by_pair"]], pair)
        treatments = {n: capacity(p, i) for i,n in enumerate(audit.LOWER) if n > 1}
        require(treatments[2]["dispatch_reduction"] == p["hypothetical_fewer_direct_calls"]
                and treatments[2]["root_words"] == p["words"], "census disagreement")
        for n, cells in treatments.items():
            bucket = totals.setdefault(n, dict.fromkeys(cells, 0))
            for key,value in cells.items():
                bucket[key] += value
        strata[pair] = dict(rows=p["rows"], longest=p["longest"], runs=p["run_count"],
                            actual_root_setters=p["setters"], thresholds=treatments)
    for row in totals.values():
        row["share_of_direct_calls"] = audit.ratio(row["dispatch_reduction"], calls)
    breaks = {k: {why: sum(w[k][i] for w in windows) for i,why in enumerate(audit.REASONS)}
              for k in ("discarded", "ended")}
    return dict(score=False, execution="ordinary", launcher_sha256=census.get("log_sha256"),
                interval=bounds, first_end=windows[0]["end"], last_end=windows[-1]["end"],
                windows=len(windows), direct_calls=calls, accepted=accepted, **breaks,
                totals=totals, families=strata, limitations=census["limitations"] + [
                    "Whole report timestamps cannot assign individual calls to a route.",
                    "Reduction counts exclude state transitions and unobserved indirect work.",
                    "No command timing or break-even length is predicted."])


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("log", type=Path)
    cli.add_argument("--interval", nargs=2, metavar=("START", "STOP"))
    cli.add_argument("--out", type=Path)
    args = cli.parse_args()
    result = json.dumps(report(audit.audit(args.log), args.interval), indent=2)
    if args.out:
        with args.out.open("x", encoding="ascii") as dest:
            print(result, file=dest)
    print(result)
