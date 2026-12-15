"""Compare a frozen creation catalog with later PSO stalls, without compiling pipelines."""

import argparse
from collections import defaultdict
from dataclasses import dataclass
from datetime import datetime
import hashlib
import json
from pathlib import Path
import re


@dataclass(frozen=True, slots=True)
class Row:
    index: int
    key: str
    known: int
    depth: int
    state: int
    family: int
    producer: int
    pixel: int
    cut: int
    sibling: int
    related: int


@dataclass(frozen=True, slots=True)
class Wait:
    key: str
    start: int
    end: int
    warmed: bool
    prior: bool


def catalog(lines):
    header = next(lines).strip().split("\t")
    if header != list(Row.__annotations__):
        raise ValueError("wrong catalog columns")
    rows = []
    seen = set()
    for line in lines:
        columns = line.strip().split("\t")
        if columns[0] == "#end":
            records, keys, draws, masks = map(int, columns[1:])
            if (keys != len(rows) or not rows or rows[-1].index >= records or not draws
                    or next(lines, None) is not None):
                raise ValueError("catalog footer mismatch")
            return rows, dict(records=records, keys=keys, draws=draws, masks=masks)
        row = Row(int(columns[0]), columns[1], *map(int, columns[2:]))
        if (not re.fullmatch("[0-9a-f]{32}", row.key) or row.key in seen or row.index < 0
                or rows and row.index <= rows[-1].index
                or any(v not in (0, 1) for v in (row.known, row.depth, row.cut, row.sibling))
                or row.known and (row.cut or row.sibling or row.related)):
            raise ValueError("invalid or duplicate catalog row")
        rows.append(row)
        seen.add(row.key)
    raise ValueError("truncated catalog")


def read_waits(lines):
    waits = []
    for line in lines:
        if "pipeline: stall on draw/dispatch " not in line:
            continue
        timestamp = datetime.fromisoformat(line.split()[0].replace("Z", "+00:00"))
        fields = dict(re.findall(r"(\w+)=(\S+)", line))
        if timestamp.tzinfo is None or not re.fullmatch("[0-9a-f]{32}", fields["key"]):
            raise ValueError("missing timestamp or key")
        if any(fields[key] not in {"false", "true"} for key in ("prior_draw", "warmed")):
            raise ValueError("missing draw evidence")
        end = round(timestamp.timestamp() * 1_000_000)
        # The logger truncates to whole milliseconds before formatting.
        duration = int(fields["ms"])
        if duration < 50:
            raise ValueError("unexpected short stall")
        waits.append(Wait(fields["key"], end - duration * 1000, end,
                          fields["warmed"] == "true", fields["prior_draw"] == "true"))
    return sorted(waits, key=lambda r: (r.end, r.key))


def union_ms(waits):
    covered = 0
    last = 0
    for start, end in sorted((w.start, w.end) for w in waits):
        covered += max(0, end - max(last, start))
        last = max(last, end)
    return round(covered / 1000, 3)


def startup(rows):
    """No holdout input here. Compare three existing selectors and a distance baseline."""
    unknown = [r for r in rows if not r.known]
    related = sorted((r for r in unknown if r.related), key=lambda r: r.related)
    # Nearest earlier/later creation in identical state that the seed drew.
    distances = {}
    for order in (rows, reversed(rows)):
        anchors = {}
        for row in order:
            if row.known:
                anchors[row.state] = row.index
            elif row.depth and row.state in anchors:
                distance = abs(row.index - anchors[row.state])
                distances[row.key] = min(distance, distances.get(row.key, distance))
    neighbors = sorted((r for r in unknown if r.key in distances),
                       key=lambda r: (distances[r.key], r.index))
    return {
        "cuts": [(r.key, None) for r in unknown if r.cut],
        "siblings": [(r.key, None) for r in unknown if r.sibling],
        "related": [(r.key, None) for r in related],
        "state_distance": [(r.key, None) for r in neighbors[:512]],
    }


def follow(rows, waits, use_stages, burst=8):
    """Wait-completion triggers only. Do not consult future demand or cost."""
    by_key = {r.key: r for r in rows}
    groups = defaultdict(list)

    def signals(r):
        if use_stages:
            if r.family:
                yield "family", r.family
            if r.pixel:
                yield "pixel", r.pixel
            if r.producer:
                yield "producer", r.producer
        elif r.state:
            yield "state", r.state

    for row in rows:
        if row.depth and not row.known:
            for signal in signals(row):
                groups[signal].append(row)
    observed, proposed = set(), set()
    plan = []
    for wait in waits:
        if wait.key in observed:
            continue
        observed.add(wait.key)
        seed = by_key.get(wait.key)
        if seed is None or not seed.depth:
            continue
        choices = {}
        for signal in signals(seed):
            for row in groups[signal]:
                if row.key not in proposed and row.key not in observed:
                    choices[row.key] = choices.get(row.key, 0) + 1
        def order(key):
            row = by_key[key]
            return -choices[key], abs(row.index - seed.index), row.index

        for key in sorted(choices, key=order)[:burst]:
            proposed.add(key)
            plan.append((key, wait.end))
        if len(plan) >= 512:
            break
    return plan[:512]


def coverage(plan, waits, limit, budget_bytes):
    admitted = plan[:limit]
    first = {}
    for w in waits:
        first[w.key] = min(w.start, first.get(w.key, w.start))
    result = dict(limit=limit, proposals=len(admitted),
                  max_mean_bytes_per_proposal=budget_bytes // len(admitted) if admitted else None)
    if len(set(k for k, _ in admitted)) != len(admitted):
        raise ValueError("duplicate proposal")
    # Timing is rounded to milliseconds in the stall logs. Charge an
    # extra millisecond before granting any lead to reactive predictions.
    for lead in (0, 100, 500):
        hits = {key for key, when in admitted
                if key in first and (when is None or when + (lead + 1) * 1000 <= first[key])}
        remaining = union_ms(w for w in waits if w.key not in hits)
        result[f"lead_{lead}ms"] = {
            "keys": len(hits),
            "exclusive_union_ms": round(union_ms(waits) - remaining, 3),
        }
    return result


def analyze(rows, waits, budget_bytes):
    known = {r.key for r in rows if r.known}
    universe = {r.key for r in rows}
    targets = {w.key for w in waits}
    plans = startup(rows)
    plans["same_state_after_stall"] = follow(rows, waits, use_stages=False)
    plans["shared_stage_after_stall"] = follow(rows, waits, use_stages=True)
    for plan in plans.values():
        if any(key in known for key, _ in plan):
            raise ValueError("known key entered optional plan")
    # Include unknown, uncatalogued and prior-drawn misses in the denominator.
    return {
        "hypothetical_budget_bytes": budget_bytes,
        "waits": len(waits),
        "keys": len(targets),
        "unique_warmed_keys": len({w.key for w in waits if w.warmed}),
        "prior_draw_keys": len({w.key for w in waits if w.prior}),
        "already_in_seed_history": len(targets & known),
        "missing_from_base_catalog": len(targets - universe),
        "wait_sum_ms": sum(w.end - w.start for w in waits) / 1000,
        "wait_union_ms": union_ms(waits),
        "policies": {
            name: [coverage(plan, waits, n, budget_bytes) for n in (32, 64, 128, 256, 512)]
            for name, plan in plans.items()
        },
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("catalog", type=Path, help="seed TSV from the ignored frozen_catalog test")
    parser.add_argument("log", type=Path, help="one held-out launcher.log")
    parser.add_argument("--budget-mib", type=int, default=32,
                        help="hypothetical headroom for break-even cost per proposed PSO")
    args = parser.parse_args()
    if args.budget_mib <= 0:
        parser.error("a positive hypothetical memory budget is required")
    try:
        with args.catalog.open(encoding="utf-8") as file:
            rows, metadata = catalog(file)
        with args.log.open(encoding="utf-8", errors="replace") as file:
            waits = read_waits(file)
        report = analyze(rows, waits, args.budget_mib << 20)
    except (KeyError, ValueError, TypeError, IndexError, StopIteration):
        parser.error("invalid catalog or stall record")
    for key, path in (("catalog", args.catalog), ("log", args.log)):
        sha = hashlib.sha256()
        with path.open("rb") as file:
            while part := file.read(1 << 20):
                sha.update(part)
        report[f"{key}_sha256"] = sha.hexdigest()
    print(json.dumps(dict(report, catalog=metadata), indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
