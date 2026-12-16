"""Read transfer.hlsl's raw UAV planes for the private guide-01 diagnostic.

Run python -IB transfer.py half.bin transfer.bin --log transfer.log with NumPy.
Input is the pinned synthetic pack. Output planes are tightly packed little-
endian DXGI 3, 10, 3, 61 and 61 at 1712x960, concatenated in UAV order.
Exit 0 confirms a diagnostic reproducing the two archived hashes only.
Exit 3 flags a different result. Exit 1 rejects malformed evidence.
This does not admit a shader, relax an oracle band or report performance.
"""
import argparse
import hashlib
import json
import math
from pathlib import Path
import re

import numpy as np


WIDTH, HEIGHT = 1712, 960
N = WIDTH * HEIGHT
COUNT, STEP = 1024, 1 << 20
PACK_SHA = "49304b69a5db8ec12933ed3d65a31035377c833e196d7febb9c95e21b5380938"
# Independent archive from tests/guide-01/gpu.log. The transfer test omits
# the geometry branch, so its raw u1 cannot be compared directly to guide u0.
CONTROL_COLOR = "bb4f10c0b06c0e77ba019d699eff39867b7d9304545971daa1fca9af394bd515"
CONTROL_MASK = "568b0bdd2cd5e7161c2ff5ddd88c8811c498de7a382b25add7b096febb62a4cc"
COLOR_TOL = np.float32(.002)
MASK_TOL = np.float32(np.float32(.5) / np.float32(255) + np.float32(2**-20))
SAMPLE = np.dtype([("x", "<u4"), ("y", "<u4"), ("ref", "<f4", 14)])


def require(ok, message):
    if not ok:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def read(path, size):
    require(path.is_file() and path.stat().st_size == size, f"wrong size for {path.name}")
    with path.open("rb") as file:
        data = file.read(size + 1)
    require(len(data) == size, f"changed size while reading {path.name}")
    return data


def source(data):
    require(sha(data) == PACK_SHA, "expected exact guide-01 half.bin")
    require(hashlib.sha256(memoryview(data)[:-32]).digest() == data[-32:], "pack digest")
    base, normal, spec = np.frombuffer(data, "u1", 12*N, 128).reshape(3, N, 4)
    empty = np.all((base[:, :3] | normal[:, :3] | spec[:, :3]) == 0, axis=1)
    hdr = np.frombuffer(data, "<f2", 4*N, 128 + 12*N + N//2).reshape(N, 4)
    samples = np.frombuffer(data, SAMPLE, COUNT, 128 + 20*N + N//2)
    pos = samples["x"] + WIDTH * samples["y"]
    return base, empty, hdr, samples["ref"], pos


def planes(data):
    require(len(data) == 42*N, "wrong readback size or padding")
    return (
        np.frombuffer(data, "<u4", 4*N).reshape(N, 4),
        np.frombuffer(data, "<u2", 4*N, 16*N).reshape(N, 4),
        np.frombuffer(data, "<u4", 4*N, 24*N).reshape(N, 4),
        np.frombuffer(data, "u1", N, 40*N),
        np.frombuffer(data, "u1", N, 41*N),
    )


def check_log(path, hashes):
    require(path.is_file() and path.stat().st_size < 65536, "bad transfer log size")
    lines = path.read_text(encoding="utf-8-sig").splitlines()
    records = [re.fullmatch(r"transfer bytes=(\d+) sha256=([0-9a-f]{64})", line)
               for line in lines if line.startswith("transfer ")]
    require(len(records) == 5, "missing or repeated transfer receipt")
    for receipt, stride, digest in zip(records, (16, 8, 16, 1, 1), hashes):
        require(receipt and int(receipt[1]) == stride*N and receipt[2] == digest,
                "transfer bytes or digest disagree with host")


def point(i, pos):
    return {"sample": int(i), "x": int(pos[i] % WIDTH), "y": int(pos[i] // WIDTH)}


def srgb(byte):
    u = byte / 255.
    return u / 12.92 if u <= .04045 else ((u + .055) / 1.055)**2.4


def inspect_srgb(base, empty, decoded, narrowed, ref, pos):
    # The payload naturally covers all 256 codes in every channel. A
    # single transfer table must explain every occurrence across the plane.
    table = np.empty(256, dtype="<u4")
    require(np.all(np.bincount(base[:, 0], minlength=256) > 0), "incomplete sRGB coverage")
    table[base[:, 0]] = decoded[:, 0]
    for c in range(3):
        require(np.array_equal(table[base[:, c]], decoded[:, c]), "inconsistent sRGB mapping")
    loaded = table.view("<f4")
    require(np.all(np.isfinite(loaded)) and np.all(np.diff(loaded) >= 0)
            and loaded[0] == 0 and loaded[-1] == 1, "sRGB range or monotonicity")
    require(np.all(narrowed[:, 3] == 0x3c00), "alpha store")
    require(np.all(np.isfinite(narrowed.view("<f2"))), "nonfinite half store")
    expected_half = loaded.astype("<f2").view("<u2")
    half_changes = sum(int(np.count_nonzero(narrowed[:, c] != expected_half[base[:, c]]))
                       for c in range(3))
    # Reintroduce only the two control empty-geometry writes. Use the actual
    # typed half results everywhere else, even where CPU rounding differs.
    color = narrowed.copy()
    color[empty, :3] = 0x3800
    ideal = np.asarray([srgb(i) for i in range(256)])
    expected = ideal[base[pos, :3]].astype("<f4")
    expected[empty[pos]] = np.float32(.5)
    require(np.array_equal(expected, ref[:, :3]) and np.all(ref[:, 3] == 1), "sRGB oracle")
    actual = color.view("<f2")[pos, :3].astype("<f4")
    error = np.abs(actual - expected)
    outside = []
    for i, c in np.argwhere(error > COLOR_TOL):
        code = base[pos[i], c]
        outside.append({
            **point(i, pos), "channel": int(c), "code": int(code),
            "reference": float(expected[i, c]), "load": float(loaded[code]),
            "half": float(actual[i, c]), "load_outside": bool(
                abs(loaded[code] - expected[i, c]) > COLOR_TOL),
            "store_matches_round_to_nearest": bool(color[pos[i], c] == expected_half[code]),
        })
    return {
        "guide_u0_sha256": sha(color),
        "empty_pixels": int(np.count_nonzero(empty)),
        "load_f32_bits_by_code": table.tolist(),
        "max_load_vs_srgb": float(np.max(np.abs(loaded - ideal))),
        "half_channels_different_from_round_to_nearest": half_changes,
        "oracle_max": float(error.max()), "oracle_outside": len(outside), "outliers": outside,
    }


def fixed12(value):
    # Empirical hypothesis from the development lattice. No API guarantee.
    # First truncate to 12 fractional bits, then convert to the nearest R8
    # code with half ties down. Exact in binary64 on the diagnostic range.
    return np.ceil(np.floor(value * 4096) * (255 / 4096) - .5)


def inspect_sweep(sweep):
    # Every grid value is exactly representable in binary32. A monotone
    # grid brackets the output of each HDR conversion to one or two codes.
    grid = sweep[:STEP+1]
    require(np.array_equal(sweep[STEP+1:], grid[:N-STEP-1]), "repeated lattice differs")
    deltas = np.diff(grid.astype(np.int16))
    require(grid[0] == 0 and grid[-1] == 255 and np.all((deltas == 0) | (deltas == 1)),
            "nonmonotone or incomplete R8 lattice")
    transitions = 1 + np.flatnonzero(deltas)
    midpoint = (np.arange(255) + .5) * STEP / 255
    # Displacements in code units relative to exact nearest thresholds.
    # An observed change has a bracket of one grid quantum.
    displacement = (transitions - midpoint) * (255 / STEP)
    values = np.arange(STEP+1, dtype=np.float64) / STEP
    return {
        "step": STEP, "first_index_by_code_1_to_255": transitions.tolist(),
        "min_transition_minus_ideal_codes": float(displacement.min()),
        "max_transition_minus_ideal_codes": float(displacement.max()),
        "quantum_codes": 255 / STEP,
        "different_from_nearest_even": int(np.count_nonzero(grid != np.rint(values * 255))),
        "different_from_truncate12_then_nearest_even": int(np.count_nonzero(
            grid != np.rint(np.floor(values * 4096) * (255 / 4096)))),
        "different_from_truncate12_then_nearest_ties_down": int(
            np.count_nonzero(grid != fixed12(values))),
    }


def mask_reference(rgb):
    if not all(map(math.isfinite, rgb)):
        return 0.
    y = math.fsum(max(0., float(x)) * w for x, w in zip(rgb, (.2126, .7152, .0722)))
    return .85 * max(0., min(1., (y - 4.) / 12.))


def inspect_hdr(hdr, decoded, measured, sweep, mask, ref, pos):
    luma = decoded[:, 3].view("<f4")
    pre = measured[:, 3].view("<f4")
    require(np.all(np.isfinite(luma)) and np.all(luma >= 0), "invalid luma")
    require(np.all(np.isfinite(pre)) and np.all((0 <= pre) & (pre <= np.float32(.85))),
            "invalid pre-store mask")
    require(np.max(mask) <= 217, "invalid R8 mask")
    not_nearest = outside_grid = ambiguous = not_fixed12 = 0
    largest_luma = largest_mask = 0.
    for start in range(0, N, 65536):
        idx = slice(start, start + 65536)
        source_rgb = hdr[idx, :3].astype("<f4")
        pixel = measured[idx, :3].view("<f4")
        # Allow quieting of a NaN payload only. Preserve all finite bits,
        # signed zero and infinity signs at the SRV load.
        equal = (source_rgb.view("<u4") == measured[idx, :3]) | (np.isnan(source_rgb) & np.isnan(pixel))
        require(np.all(equal), "radiance load changed")
        invalid = ~np.isfinite(source_rgb).all(axis=1)
        require(np.all((luma[idx][invalid] == 0) & (pre[idx][invalid] == 0)), "invalid HDR guard")
        source_rgb[invalid] = 0
        r, g, b = np.maximum(source_rgb, 0).astype(np.float64).T
        expected_luma = r * .2126 + g * .7152 + b * .0722
        expected_mask = .85 * np.clip((expected_luma - 4.) / 12., 0., 1.)
        largest_luma = max(largest_luma, float(np.max(abs(expected_luma - luma[idx]))))
        largest_mask = max(largest_mask, float(np.max(abs(expected_mask - pre[idx]))))
        value = pre[idx].astype(np.float64)
        not_nearest += int(np.count_nonzero(np.rint(value * 255) != mask[idx]))
        not_fixed12 += int(np.count_nonzero(fixed12(value) != mask[idx]))
        low = sweep[np.floor(value * STEP).astype(np.int32)]
        high = sweep[np.ceil(value * STEP).astype(np.int32)]
        ambiguous += int(np.count_nonzero(low != high))
        outside_grid += int(np.count_nonzero((mask[idx] < low) | (mask[idx] > high)))

    expected = np.asarray([mask_reference(rgb) for rgb in hdr[pos, :3]], dtype="<f4")
    require(np.array_equal(expected, ref[:, 13]), "mask oracle")
    actual = mask[pos].astype("<f4") / np.float32(255)
    error = np.abs(actual - expected)
    outside = []
    for i in np.flatnonzero(error > MASK_TOL):
        at = pos[i]
        value = float(pre[at])
        outside.append({
            **point(i, pos), "input_half_bits": hdr[at, :3].view("<u2").tolist(),
            "reference": float(expected[i]), "luma": float(luma[at]), "pre_store": value,
            "pre_store_outside": bool(abs(pre[at] - expected[i]) > MASK_TOL),
            "ideal_nearest": round(value * 255), "actual": int(mask[at]),
            "grid_bracket": [int(sweep[math.floor(value * STEP)]),
                             int(sweep[math.ceil(value * STEP)])],
        })
    return {
        "guide_u4_sha256": sha(mask),
        "max_luma_vs_binary64": largest_luma, "max_pre_store_vs_binary64": largest_mask,
        "different_from_nearest_even": not_nearest, "grid_bracket_ambiguous": ambiguous,
        "different_from_truncate12_then_nearest_ties_down": not_fixed12,
        "outside_grid_bracket": outside_grid, "oracle_max": float(error.max()),
        "oracle_outside": len(outside), "outliers": outside,
    }


def evaluate(pack, data):
    base, empty, hdr, ref, pos = source(pack)
    decoded, narrowed, measured, sweep, mask = views = planes(data)
    color = inspect_srgb(base, empty, decoded, narrowed, ref, pos)
    lattice = inspect_sweep(sweep)
    bias = inspect_hdr(hdr, decoded, measured, sweep, mask, ref, pos)
    return {
        "scope": "untimed transfer diagnostic only",
        "pack_sha256": PACK_SHA, "transfer_sha256": sha(data),
        "plane_sha256": [sha(v) for v in views],
        "archived_u0_matches": color["guide_u0_sha256"] == CONTROL_COLOR,
        "archived_u4_matches": bias["guide_u4_sha256"] == CONTROL_MASK,
        "srgb": color, "lattice": lattice, "mask": bias,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pack", type=Path)
    parser.add_argument("transfer", type=Path)
    parser.add_argument("--log", type=Path, help="verify the five readback hashes from the host")
    args = parser.parse_args()
    try:
        report = evaluate(read(args.pack, 33_757_856), read(args.transfer, 42*N))
        if args.log:
            check_log(args.log, report["plane_sha256"])
        report["host_hashes_verified"] = bool(args.log)
    except (OSError, ValueError) as exc:
        print(json.dumps({"malformed": str(exc)}))
        return 1
    print(json.dumps(report, indent=2, allow_nan=False))
    return 0 if report["archived_u0_matches"] and report["archived_u4_matches"] else 3


if __name__ == "__main__":
    raise SystemExit(main())
