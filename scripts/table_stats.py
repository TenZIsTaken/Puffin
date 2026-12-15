"""Summarize repeated replay-tables --native runs on one trace and binary."""

import argparse
import json
import math
from pathlib import Path
import random
import re
from statistics import median


ORDERS = ("ABBA", "BAAB")
SEED = 711
RESAMPLES = 5000


def percentile(values, fraction):
    return sorted(values)[math.ceil(fraction * len(values)) - 1]


def pairs(samples):
    changes = []
    for start in range(0, len(samples), 4):
        order = ORDERS[(start // 4) % 2]
        block = samples[start:start + 4]
        a, b = (sum(n for n, tag in zip(block, order) if tag == label) for label in "AB")
        changes.append(100 * (b - a) / a)
    return changes


def identity(run):
    if not isinstance(run, dict):
        raise ValueError("expected a replay report")
    # The initial native runner supported only production and one pass.
    decoder = run.get("decoder", "production")
    passes = run.get("passes_per_batch", 1)
    if decoder not in ("production", "blocks"):
        raise ValueError("unknown decoder")
    if type(passes) is not int or not 1 <= passes <= 32:
        raise ValueError("invalid passes_per_batch")
    for key, value in (
        ("a", "native baked layout"), ("b", "Puffin decode"),
        ("workers", 1), ("calls_per_batch", 65536 * passes),
        ("order", "alternating ABBA BAAB"),
        ("exact_preflight_and_postflight", True), ("scratch_growths_timed", 0),
    ):
        if type(run.get(key)) is not type(value) or run[key] != value:
            raise ValueError(f"invalid or missing {key}")
    for key in ("capture_hash", "binary_blake3"):
        if not isinstance(run.get(key), str) or not re.fullmatch("[0-9a-f]{64}", run[key]):
            raise ValueError(f"invalid or missing {key}")
    blocks = run.get("blocks_per_phase")
    if type(blocks) is not int or blocks not in range(2, 65, 2):
        raise ValueError("expected 2..64 even blocks")
    for key in ("aa", "ab"):
        phase = run.get(key)
        if not isinstance(phase, dict):
            raise ValueError(f"missing {key} phase")
        for field in ("wall_ns", "thread_cycles"):
            if field == "thread_cycles" and field in phase and phase[field] is None:
                continue
            values = phase.get(field)
            if (not isinstance(values, list) or len(values) != 4 * blocks
                    or any(type(n) is not int or not 0 < n < 2**64 for n in values)):
                raise ValueError(f"invalid {key} {field} samples")
    return run["capture_hash"], run["binary_blake3"], blocks, decoder, passes


def interval(changes):
    # Resample whole processes, then whole blocks within each order.
    rng = random.Random(SEED)
    draws = []
    for _ in range(RESAMPLES):
        process = []
        for run in rng.choices(changes, k=len(changes)):
            even, odd = run[::2], run[1::2]
            process.append(median(rng.choices(even, k=len(even)) + rng.choices(odd, k=len(odd))))
        draws.append(median(process))
    return [percentile(draws, p) for p in (0.025, 0.975)]


def summarize(runs, field):
    if any(run[p][field] is None for run in runs for p in ("aa", "ab")):
        return None
    aa = [pairs(run["aa"][field]) for run in runs]
    ab = [pairs(run["ab"][field]) for run in runs]
    noise = max(percentile(list(map(abs, run)), 0.95) for run in aa)
    by_order = {o: [median(run[i::2]) for run in ab] for i, o in enumerate(ORDERS)}
    bounds = interval(ab)
    per_call = {"A": [], "B": []}
    for run in runs:
        for label, times in per_call.items():
            samples = [v for i, v in enumerate(run["ab"][field])
                       if ORDERS[(i // 4) % 2][i % 4] == label]
            times.append(median(samples) / run["calls_per_batch"])
    return {
        "median_per_call_native": median(per_call["A"]),
        "median_per_call_puffin": median(per_call["B"]),
        "aa_max_p95_abs_change_pct": noise,
        "ab_run_medians_pct": list(map(median, ab)),
        "ab_order_medians_by_run_pct": by_order,
        "ab_median_change_pct": median(map(median, ab)),
        "ab_interval_95_pct": bounds,
    }


def analyze(runs):
    if not runs or len({identity(run) for run in runs}) != 1:
        raise ValueError("expected one trace, binary, decoder, pass count and block count")
    samples = {(tuple(r["aa"]["wall_ns"]), tuple(r["ab"]["wall_ns"])) for r in runs}
    if len(samples) != len(runs):
        raise ValueError("duplicate run")
    capture, binary, blocks, decoder, passes = identity(runs[0])
    return {
        "scope": "Single-thread binding-list batches only. No frame or game inference.",
        "capture_hash": capture, "binary_blake3": binary, "runs": len(runs),
        "blocks_per_phase": blocks, "decoder": decoder, "passes_per_batch": passes,
        "method": "Median run effect. Percentile bootstrap over processes and blocks within order.",
        "resamples": RESAMPLES, "seed": SEED,
        "wall_ns": summarize(runs, "wall_ns"),
        "thread_cycles": summarize(runs, "thread_cycles"),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reports", nargs="+", type=Path, help="run.json from each fresh process")
    args = parser.parse_args()
    try:
        runs = [json.loads(path.read_text(encoding="utf-8")) for path in args.reports]
        print(json.dumps(analyze(runs), indent=2))
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
