"""Validate one FSR1 result against its local pack, then summarize paired blocks."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import replay_stats as replay


def integer(value, minimum=0):
    if type(value) is not int or not minimum <= value < 2**64:
        raise ValueError("expected an in-range integer")
    return value


def match_pack(data, result):
    if len(data) < 128 or len(data) > 96 << 20:
        raise ValueError("invalid pack size")
    body = memoryview(data)[:-32]
    digest = hashlib.sha256(body).digest()
    if digest != data[-32:] or digest.hex() != result["payload_sha256"]:
        raise ValueError("pack checksum mismatch")
    label, filmic, width, height, seed = struct.unpack_from("<4s4I", body)
    if label not in (b"FSR1", b"FSP1") or label.decode() != result["format"] or filmic > 1:
        raise ValueError("unsupported pack")
    if (width, height) not in ((257, 193), (2560, 1440)):
        raise ValueError("unsupported grid")
    if (filmic, width, height, seed) != tuple(integer(result[k]) for k in ("filmic", "width", "height", "seed")):
        raise ValueError("pack identity mismatch")
    offset = 20
    if label == b"FSP1":
        variant, inline = struct.unpack_from("<II", body, offset)
        if variant not in (1, 2) or inline > 1:
            raise ValueError("unsupported promotion")
        if (integer(result["variant"]), integer(result["inline_cb"])) != (variant, inline):
            raise ValueError("promotion identity mismatch")
        offset += 8
    for expected in (None, result["replacement_sha256"], result["native_sha256"]):
        length = struct.unpack_from("<I", body, offset)[0]
        offset += 4
        if length < 32 or length > 65536 or offset + length > len(body) or body[offset:offset+4] != b"DXBC":
            raise ValueError("invalid shader container")
        if expected and hashlib.sha256(body[offset:offset+length]).hexdigest() != expected:
            raise ValueError("shader mismatch")
        offset += length


def analyze(data, result, blocks):
    if result["format"] not in ("FSR1", "FSP1") or result["synthetic"] is not True:
        raise ValueError("expected synthetic replay")
    if result["negative_control_rejected"] is not True or result["exact_match"] is not True:
        raise ValueError("unverified output")
    for key in ("output_sha256", "replacement_sha256", "native_sha256", "payload_sha256"):
        if not re.fullmatch(r"[0-9a-f]{64}", result[key]):
            raise ValueError("invalid digest")
    if result["replacement_sha256"] == result["native_sha256"]:
        raise ValueError("identical arms")
    match_pack(data, result)
    if not replay.MIN_BLOCKS <= blocks <= 128 or blocks % 2 or integer(result["blocks"]) != blocks:
        raise ValueError("invalid planned block count")
    hz = integer(result["frequency_hz"], 1)
    if len(result["samples"]) != 2 * blocks:
        raise ValueError("incomplete replay")
    times = {"aa": [], "ab": []}
    clocks, pressure = [], []
    for i, sample in enumerate(result["samples"]):
        b, phase = i // 2, ("aa", "ab")[i % 2]
        if (integer(sample["block"]), sample["phase"], sample["labels"]) != (b, phase, replay.ORDERS[b % 2]):
            raise ValueError("incorrect counterbalance or phase")
        if len(sample["ticks"]) != 4 or len(sample["mhz"]) != 2:
            raise ValueError("missing sample")
        for value in sample["ticks"]:
            times[phase].append(replay.Sample(integer(value, 1), None, None))
        clocks.extend(integer(value) for value in sample["mhz"] if integer(value) > 0)
        used, budget = integer(sample["local_used"]), integer(sample["local_budget"])
        if budget:
            pressure.append(100 * used / budget)
    phases = {}
    for phase, samples in times.items():
        summary = replay.summarize(samples, hz)
        phases[phase] = {key: value for key, value in summary.items() if "clock" not in key and "vram" not in key}
        phases[phase]["draw_us"] = phases[phase].pop("dispatch_us")
    noise = phases["aa"]["p95_abs_change_pct"]
    ab = phases["ab"]
    bounds = [*ab["interval_95_pct"], *ab["median_by_order_pct"].values()]
    direction = "shorter" if max(bounds) < -noise else "longer" if min(bounds) > noise else "uncertain"
    return {
        "scope": "Synthetic fullscreen draw with different bindings. No gameplay inference.",
        "verdict": "inconclusive",
        "limitations": ["One process.", "Block telemetry only.", "Synthetic input and vertex shader."],
        "payload_sha256": result["payload_sha256"], "output_sha256": result["output_sha256"],
        "raw_direction": direction,
        "mhz_available": len(clocks), "mhz_expected": 4 * blocks,
        "mhz_range": [min(clocks), max(clocks)] if clocks else None,
        "budget_blocks_available": len(pressure), "budget_blocks_expected": 2 * blocks,
        "local_budget_peak_pct": max(pressure, default=None),
        **phases,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pack", type=Path)
    parser.add_argument("result", type=Path)
    parser.add_argument("--blocks", type=int, required=True)
    args = parser.parse_args()
    try:
        report = analyze(args.pack.read_bytes(), json.loads(args.result.read_text(encoding="utf-8-sig")), args.blocks)
        print(json.dumps(report, indent=2, allow_nan=False))
    except (OSError, ValueError, KeyError, TypeError, struct.error) as err:
        parser.error(str(err))


if __name__ == "__main__":
    main()
