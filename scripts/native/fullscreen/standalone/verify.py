"""Check both compact grading branches and report paired synthetic GPU costs."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
from statistics import median
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from native.fullscreen.standalone import generate as fixture

require = fixture.require
ORDERS = ("ABDC", "BCAD", "CDBA", "DACB")
ARMS = dict(A="original", B="three_cbv", C="compact", D="native_fixed")


def read_json(path):
    def unique(items):
        require(len(items) == len(dict(items)), "duplicate result field")
        return dict(items)
    require(0 < path.stat().st_size <= 256 * 1024, "unexpected result length")
    obj = json.loads(path.read_text(encoding="utf-8-sig"), object_pairs_hook=unique)
    require(isinstance(obj, dict), "expected a result object")
    return obj


def number(n, minimum=0):
    require(type(n) is int and minimum <= n < 1 << 64, "invalid unsigned measurement")
    return n


def check_inputs(folder):
    for i, mode in enumerate(fixture.MODES):
        raw = fixture.read(folder / (mode + ".fsr"), 61739540)
        require(sha256(memoryview(raw)[:-32]).digest() == raw[-32:] and raw[-32:].hex() == fixture.OUTPUT[i],
                "changed FSP1 payload")
        del raw
    for code, path, size in [("C", "compact.dxil", 15116), ("D", "native.dxil", 15744)]:
        require(sha256(fixture.read(folder / path, size)).hexdigest() == fixture.PROGRAMS[code],
                "changed shader sidecar")
    require(fixture.read(folder / "lanes.bin", 96) == struct.pack("<24I", *range(3, 26), 0),
            "wrong lane mapping or padding")


def check_controls(result, mode, blocks):
    require(result["format"] == "compact-grading-1" and result["synthetic"] is True, "wrong experiment")
    require(tuple(number(result[k]) for k in ("filmic", "width", "height", "seed")) ==
            (mode, 2560, 1440, 517), "wrong synthetic input")
    require(result["payload_sha256"] == fixture.OUTPUT[mode] and result["packet_sha256"] == fixture.LANES
            and result["programs"] == list(fixture.PROGRAMS.values()), "unexpected payload or shader")
    require(result["raw_shifts"] == [4, 12, 8] and all(type(n) is int for n in result["raw_shifts"]),
            "wrong raw shifts")
    require(result["exact_match"] is True and number(result["binding_checks"]) == (2 if blocks else 1)
            and number(result["verified_images"]) == (48 + blocks * 8 if blocks else 16),
            "missing image, binding or negative verification")
    require(re.fullmatch("[a-f0-9]{64}", result["output_sha256"]), "missing output hash")
    require(isinstance(result["controls"], list) and len(result["controls"]) == 5, "missing controls")
    for i, control in enumerate(result["controls"]):
        changed = number(control["changed"])
        active = i in (0, 1, 3, 2 if mode else 4)
        require(changed <= 2560 * 1440 and (changed > 0) == active, "wrong control sensitivity")
        require(re.fullmatch("[a-f0-9]{64}", control["sha256"])
                and (control["sha256"] != result["output_sha256"]) == active, "inconsistent challenge image")


def inspect(result, mode, blocks):
    require(blocks in (0, 8, 16, 24, 32) and number(result["blocks"]) == blocks, "wrong measurement plan")
    check_controls(result, mode, blocks)
    hz = number(result["frequency_hz"], 1)
    require(type(result["samples"]) is list and len(result["samples"]) == blocks * 2, "missing blocks")
    out = dict(output_sha256=result["output_sha256"], verified_images=result["verified_images"],
               changed_pixels=[v["changed"] for v in result["controls"]], frequency_hz=hz)
    if not blocks:
        return out
    observations, nulls, clocks, pressure = [], [], [], []
    previous = 0
    for i, sample in enumerate(result["samples"]):
        b, j = divmod(i, 2)
        labels = ORDERS[b % 4]
        active = bool((b // 4 + b + j) % 2)
        require(number(sample["block"]) == b and sample["labels"] == labels
                and sample["issued"] == (labels if active else "AAAA"), "wrong phase or counterbalance")
        ticks = list(map(number, sample["timestamps"]))
        require(len(ticks) == 8 and ticks[0] > previous and ticks == sorted(ticks),
                "missing, overlapping or nonmonotonic timestamps")
        previous = ticks[-1]
        delta = [ticks[k + 1] - ticks[k] for k in range(0, 8, 2)]
        require(min(delta) > 0, "zero GPU duration")
        (observations if active else nulls).append(dict(zip(labels, delta)))
        require(type(sample["mhz"]) is list and len(sample["mhz"]) == 2, "clock count")
        clocks.extend(number(n) for n in sample["mhz"] if number(n))
        used, budget = map(number, (sample["local_used"], sample["local_budget"]))
        require(budget or not used, "missing budget")
        if budget:
            pressure.append(100 * used / budget)

    def changes(rows, denominator):
        return [100 * (r["C"] / r[denominator] - 1) for r in rows]

    out["median_us"] = {name: median(r[arm] for r in observations) * 1e6 / hz for arm, name in ARMS.items()}
    out["compact_vs_pct"] = {}
    for arm in ("A", "B", "D"):
        actual = changes(observations, arm)
        baseline = changes(nulls, arm)
        out["compact_vs_pct"][ARMS[arm]] = dict(
            paired_median=median(actual), order_medians={s: median(actual[j::4]) for j, s in enumerate(ORDERS)},
            all_original_median=median(baseline), all_original_max_abs=max(map(abs, baseline)))
    out.update(clock_samples=len(clocks), clock_expected=4 * blocks,
               clock_range_mhz=[min(clocks), max(clocks)] if clocks else None,
               budget_samples=len(pressure), budget_expected=2 * blocks,
               peak_local_budget_pct=max(pressure, default=None))
    return out


def check_prior(folder, mode, report):
    """Optional independent output check against the archived companion FSR1 run."""
    prior = read_json(folder / (fixture.MODES[mode] + ".json"))
    require(prior["format"] == "FSR1" and prior["synthetic"] is True and prior["exact_match"] is True
            and prior["negative_control_rejected"] is True and prior["payload_sha256"] == fixture.ORIGINAL[mode]
            and prior["replacement_sha256"] == fixture.PROGRAMS["A"] and prior["native_sha256"] == fixture.PROGRAMS["D"]
            and prior["output_sha256"] == report["output_sha256"], "FSR1 companion mismatch")
    require(tuple(number(prior[k]) for k in ("filmic", "width", "height", "seed", "blocks")) ==
            (mode, 2560, 1440, 517, 0) and prior["samples"] == [], "wrong FSR1 companion")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", type=Path)
    parser.add_argument("legacy", type=Path)
    parser.add_argument("filmic", type=Path)
    parser.add_argument("--blocks", type=int, default=0, choices=(0, 8, 16, 24, 32))
    parser.add_argument("--reference", type=Path, help="archived FSR1 legacy.json + filmic.json")
    args = parser.parse_args()
    check_inputs(args.fixture)
    results = {}
    for mode, path in enumerate((args.legacy, args.filmic)):
        report = inspect(read_json(path), mode, args.blocks)
        if args.reference:
            check_prior(args.reference, mode, report)
        results[fixture.MODES[mode]] = report
    require(results["legacy"]["output_sha256"] != results["filmic"]["output_sha256"], "identical branches")
    print(json.dumps(dict(scope="Synthetic full-size shader binding and draw only. Single-process results per branch.",
                          companion_checked=bool(args.reference), blocks=args.blocks, results=results), indent=2))


if __name__ == "__main__":
    main()
