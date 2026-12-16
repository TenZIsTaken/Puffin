"""Check an FSH1 list or FST1 strip against the companion synthetic FSR1 preflight."""

import argparse
import json
from pathlib import Path
import re
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import generate
import replay_stats
import strip_case
import summarize


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read_json(path):
    def unique(pairs):
        require(len(dict(pairs)) == len(pairs), "duplicate field")
        return dict(pairs)
    return json.loads(path.read_text(encoding="utf-8-sig"), object_pairs_hook=unique)


def invocation(result, pixels):
    require(summarize.integer(result["topology"]) == 5 and summarize.integer(result["vertex_stride"]) == 8
            and result["vertex_data_sha256"] == generate.ref.sha(strip_case.VERTICES), "unexpected strip input")
    for key, draw in (("draw", strip_case.DRAW), ("wrong_offset_draw", strip_case.WRONG_DRAW)):
        require(type(result[key]) is list and [summarize.integer(v) for v in result[key]] == draw, "wrong " + key)
    require(summarize.integer(result["wrong_offset_pixels"]) in (pixels // 2, (pixels + 1) // 2)
            and re.fullmatch("[0-9a-f]{64}", result["wrong_offset_sha256"])
            and result["wrong_offset_sha256"] != result["output_sha256"], "missing offset challenge")


def inspect(folder, mode, fixed, result, blocks, strip=False):
    plan = read_json(folder / "hoisted.json")
    magic = "FST1" if strip else "FSH1"
    require(plan["format"] == magic and plan["synthetic"] is True, "unexpected generation receipt")
    names = ["vertex", "translated", "native", "hoisted_vertex", "hoisted_pixel"]
    if strip:
        names.append("strip_vertex")
    programs = {name: (folder / (name + ".dxil")).read_bytes() for name in names}
    require(plan["programs"] == {k: generate.ref.sha(v) for k, v in programs.items()}, "changed program")
    for suffix in ("fsr", "fsh"):
        require(128 <= (folder / (mode + "." + suffix)).stat().st_size <= 96 << 20, "pack length")
    original = (folder / (mode + ".fsr")).read_bytes()
    payload = (folder / (mode + ".fsh")).read_bytes()
    require(generate.envelope(original, programs, strip) == payload, "changed programs or resources")
    require(plan["packs"][mode] == {"FSR1": original[-32:].hex(), magic: payload[-32:].hex()},
            "generation digest mismatch")
    summarize.match_pack(original, fixed)
    require(fixed["format"] == "FSR1" and summarize.integer(fixed["blocks"]) == 0 and fixed["samples"] == [],
            "provide the companion untimed FSR1 preflight")
    require(result["format"] == magic and result["payload_sha256"] == payload[-32:].hex(),
            "wrong candidate envelope")
    expected = (int(mode == "filmic"), *generate.pack.SIZES[plan["size"]], plan["seed"])
    require(struct.unpack_from("<4I", payload, 4) == expected, "wrong dimensions or input")
    for obj in (fixed, result):
        require(tuple(summarize.integer(obj[k]) for k in ("filmic", "width", "height", "seed")) == expected,
                "mismatched result identity")
        require(summarize.integer(obj["variant"]) == summarize.integer(obj["inline_cb"]) == 0
                and obj["synthetic"] is obj["exact_match"] is obj["negative_control_rejected"] is True,
                "missing image evidence")
    require(result["gradient_control_rejected"] is True, "missing gradient challenge")
    controls = (("original_strip_vs", "strip_vertex"), ("replacement", "translated")) if strip else (
        ("fixed_vs", "vertex"), ("fixed_ps", "native"))
    for label, name in (*controls, ("hoisted_vs", "hoisted_vertex"), ("hoisted_ps", "hoisted_pixel")):
        require(result[label + "_sha256"] == plan["programs"][name], f"wrong {label}")
    require(fixed["output_sha256"] == result["output_sha256"] and re.fullmatch("[0-9a-f]{64}", result["output_sha256"]),
            "fixed control differs from original replacement")
    require(summarize.integer(result["blocks"]) == blocks and isinstance(result["samples"], list)
            and len(result["samples"]) == blocks * 2, "unexpected sample count")
    report = dict(mode=mode, sha256=result["output_sha256"], pixels=expected[1] * expected[2],
                  scope="Synthetic fixed vs hoisted draw. No gameplay inference.")
    if strip:
        invocation(result, report["pixels"])
        report.update(scope="Synthetic original bindless vs hoisted strip. No gameplay inference.",
                      draw=result["draw"], topology=result["topology"], wrong_offset_pixels=result["wrong_offset_pixels"])
    if blocks == 0:
        return report
    require(replay_stats.MIN_BLOCKS <= blocks <= 128 and blocks % 2 == 0, "unbalanced plan")
    hz = summarize.integer(result["frequency_hz"], 1)
    samples = {"aa": [], "ab": []}
    clocks, pressure = [], []
    for i, sample in enumerate(result["samples"]):
        b, phase = i // 2, ("aa", "ab")[i % 2]
        require((summarize.integer(sample["block"]), sample["phase"], sample["labels"]) ==
                (b, phase, replay_stats.ORDERS[b % 2]), "unexpected order")
        require(len(sample["ticks"]) == 4 and len(sample["mhz"]) == 2, "incomplete block")
        clocks.extend(summarize.integer(mhz) for mhz in sample["mhz"])
        used, budget = summarize.integer(sample["local_used"]), summarize.integer(sample["local_budget"])
        if budget:
            pressure.append(100 * used / budget)
        samples[phase].extend(replay_stats.Sample(summarize.integer(t, 1), None, None) for t in sample["ticks"])
    for phase, ticks in samples.items():
        stats = replay_stats.summarize(ticks, hz)
        report[phase] = {k: v for k, v in stats.items() if "clock" not in k and "vram" not in k}
        report[phase]["draw_us"] = report[phase].pop("dispatch_us")
    noise = report["aa"]["p95_abs_change_pct"]
    bounds = [*report["ab"]["interval_95_pct"], *report["ab"]["median_by_order_pct"].values()]
    report.update(raw_direction="shorter" if max(bounds) < -noise else "longer" if min(bounds) > noise else "uncertain",
                  mhz_range=[min(clocks), max(clocks)] if min(clocks) > 0 else None,
                  peak_budget_pct=max(pressure) if len(pressure) == 2 * blocks else None,
                  limits="One process, counterbalanced blocks, block clock endpoints only.")
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("mode", choices=("legacy", "filmic"))
    parser.add_argument("original", type=Path, help="FSR1 preflight JSON")
    parser.add_argument("result", type=Path, help="FSH1 or FST1 JSON")
    parser.add_argument("--blocks", type=int, default=0)
    parser.add_argument("--strip", action="store_true", help="require FST1 and the offset-3 strip control")
    args = parser.parse_args()
    report = inspect(args.folder, args.mode, read_json(args.original), read_json(args.result), args.blocks, args.strip)
    print(json.dumps(report, indent=2, allow_nan=False))
