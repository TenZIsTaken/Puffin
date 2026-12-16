"""Offline audit of one complete native/twin-filter/replay.cpp receipt.

Rebuild the synthetic SRV bytes and 2x2 mask census independently. Check
the recorded branch, draw and readback evidence against filter-slice-02.
Individual pixels aren't in the log. The GPU runner compares them directly.
Both arms are translations of the isolated filter, with no native oracle.
"""
import argparse
from collections import Counter
from functools import cache
from hashlib import sha256
import json
from pathlib import Path
import re
from statistics import fmean, median
from struct import pack, unpack

WIDTH, HEIGHT = 256, 128
PIXELS = WIDTH * HEIGHT
HZ = 1_000_000_000
DRAWS = 32
LOG_SHA = "244318599c9c48d4ea582246f64bd5d6ef96cdf5a593a2be6f64c1c0ffc9be03"
PROGRAMS = (
    (14216, "24f71902cd8549d90924da827f7e3524ccd59c56bdaa82a779d495a1c3be0854"),
    (10432, "0ed6c9a74fcafdf348124c4657ee41803835aa1584912e1218631f63014f72b7"),
)
FILES = {
    "control.dxil": PROGRAMS[0][1],
    "folded.dxil": PROGRAMS[1][1],
    "control.ll": "ef9749e7577f91294b1ad5665891081c87d949a1f094d6201c9d70fefb6cb24c",
    "folded.ll": "022d8fb953d63aa2b8f6ae7e035f67c9f7ec0f88b1bec37433c077ff24c88ed7",
    "receipt.json": "c82e7050d33d54bad37aa2d414b8b08013cab06c1334e3e58651a2034962c365",
    "vs.hpp": "dad0326d14fdb801bc714383920161911a0c1af94362be1305c4b3a2cbc65882",
    "replay-01.exe": "7d179325b5d81fd4ce7ea01e42ba17d40d0b229b3e1fe040a769ba37646d4d0b",
}
TEXTURES = {
    11: "147572db246fe7cb8f45e5d081302ecc02617b13a4cfe43b52c69090d104a893",
    15: "b79058a04176884f8844bc2afd92c39fdf6b660704df166cee946497572d338a",
    16: "9b476d5bf6946ad7ae2421c55ff501e3b764fccfe9847636ac8483bf47add20d",
    39: "1d97892be697a8967b18fba539dcb8fe5f246212066309cd911f8d497eb3f650",
}
OUTPUT_SHA = "b3bb8747dcd33b515dcb0d7716c9b9ef72746154e8961bd9942cfec8fa961404"
# Measured columns: short, long, first, second, pair cardinalities and
# same-mask, horizontal neighbor changes, under each b0 mode.
CENSUS = (
    (26695, 0, 1, 2, 2, 139),
    (8760, 17935, 14453, 2, 14454, 14778),
    (6057, 20638, 1, 18295, 18295, 17178),
    (91, 26604, 14453, 18295, 24504, 22109),
)
TIMING = re.compile(
    r"block=([0-7]) slot=([0-7]) mode=([0-3]) arm=([01]) draws=32 "
    r"from=(0|[1-9][0-9]{0,19}) to=([1-9][0-9]{0,19})"
)


def need(valid, message):
    if not valid:
        raise ValueError(message)


def digest(data):
    return sha256(data).hexdigest()


def mix(x):
    x = (x ^ (x >> 16)) * 0x7FEB352D & 0xFFFFFFFF
    x = (x ^ (x >> 15)) * 0x846CA68B & 0xFFFFFFFF
    return x ^ (x >> 16)


def f32(x):
    return unpack("<f", pack("<f", x))[0]


def packed(x, y):
    region = (x // 32 + 3 * (y // 32)) % 6
    if region == 4:
        region = 1 + ((x // 4 + y // 4) % 2)
    elif region == 5:
        region = (x // 2 + y // 2) % 4
    return 0x3F000000 | (1 + mix(y * WIDTH + x) % 63) | (0, 0x7C0, 0xF800, 0xFFC0)[region]


@cache
def input_census():
    # Model float32 multiplication and addition separately, little-endian.
    palette = [pack("<f", f32(0.1) + f32(f32(0.8) * k) / 256) for k in range(256)]
    half = pack("<f", 0.5)
    need(digest(half * (4 * PIXELS)) == TEXTURES[11], "t11 regeneration")
    for reg in (15, 16):
        data = b"".join(palette[mix((reg << 24) + k) % 256] for k in range(4 * PIXELS))
        need(digest(data) == TEXTURES[reg], f"t{reg} regeneration")
    grid = [[packed(x, y) for x in range(WIDTH)] for y in range(HEIGHT)]
    data = b"".join(pack("<I", w) + half * 3 for row in grid for w in row)
    need(digest(data) == TEXTURES[39], "t39 regeneration")
    counts = Counter()
    for y, row in enumerate(grid):
        bottom = grid[min(y + 1, HEIGHT - 1)]
        for x in range(WIDTH):
            right = min(x + 1, WIDTH - 1)
            bits = row[x] | row[right] | bottom[x] | bottom[right]
            counts[bool(bits & 0x7C0) + 2 * bool(bits & 0xF800)] += 1
    need(len(counts) == 4, "mask coverage")
    return tuple(counts[i] for i in range(4))


def check_frames(lines):
    skip, a, b, both = input_census()
    expected = []
    for arm in (0, 1):
        for mode, (short, long, first, second, pairs, neighbors) in enumerate(CENSUS):
            need(skip + short + long == PIXELS, "branch census")
            expected.append(
                f"mode={mode} arm={arm} skip={skip} short={short} long={long} "
                f"neither={skip} a={a} b={b} both={both} distinct_0={first} distinct_1={second} "
                f"pairs={pairs} varying_neighbors={neighbors} invalid=0 mismatches=0 "
                f"ia=3 prim=1 vs=3 ps={PIXELS}"
            )
        expected.append(f"arm={arm} active_pairs=44085 route_coverage=7")
    expected.append(f"exact_frames=8 pixels_each={PIXELS} sha256={OUTPUT_SHA}")
    need(lines == expected, "mode, branch, image or draw evidence")


def intervals(rows):
    need(len(rows) == 64, "interval count")
    last = None
    out = []
    for i, text in enumerate(rows):
        match = TIMING.fullmatch(text)
        need(match, "interval format or draw count")
        block, slot, mode, arm, start, stop = map(int, match.groups())
        need((block, slot) == divmod(i, 8), "block order")
        need(mode == (block // 2 + slot // 2) % 4 and arm == (block + slot) % 2, "trial order")
        need(start < stop < 2**64 and (last is None or start >= last), "timestamp sequence")
        # Unlike floating point timestamp subtraction this is exact even
        # for the absolute queue ticks above 2**53 in the observed run.
        out.append(dict(block=block, slot=slot, mode=mode, arm=arm,
                        start_tick=str(start), end_tick=str(stop), ticks=stop - start,
                        gap_before=None if last is None else start - last))
        last = stop
    return out


def summary(rows):
    arms = [[row["ticks"] for row in rows if row["arm"] == n] for n in (0, 1)]
    control, folded = arms
    need(control and len(control) == len(folded), "unbalanced comparison")
    ns = 1e9 / HZ / DRAWS

    def distribution(values):
        return dict(n=len(values), ticks=sum(values), mean=fmean(values) * ns,
                    median=median(values) * ns, low=min(values) * ns, high=max(values) * ns)

    return dict(ns_per_draw=dict(control=distribution(control), folded=distribution(folded)),
                folded_over_control=sum(folded) / sum(control),
                delta_ticks=sum(folded) - sum(control))


def measure(rows):
    samples = intervals(rows)
    report = summary(samples)
    paired = [samples[i:i + 2] for i in range(0, len(samples), 2)]
    deltas = [summary(pair)["delta_ticks"] for pair in paired]
    report.update(
        draws_per_interval=DRAWS, draws_per_arm=DRAWS * len(paired),
        matching_mode_pairs=dict(folded_lower=sum(d < 0 for d in deltas),
                                 tied=deltas.count(0), folded_higher=sum(d > 0 for d in deltas)),
        by_mode=[summary([r for r in samples if r["mode"] == m]) for m in range(4)],
        by_order={k: summary([r for r in samples if r["block"] % 2 == n])
                  for n, k in enumerate(("control_first", "folded_first"))},
        by_block=[summary(samples[i:i + 8]) for i in range(0, 64, 8)],
        by_rotation=[summary(samples[i:i + 16]) for i in range(0, 64, 16)],
        by_position=[summary([r for r in samples if r["slot"] == i]) for i in range(8)],
        by_pair_position=[summary([r for r in samples if r["slot"] // 2 == i]) for i in range(4)],
        samples=samples,
    )
    return report


def audit(payload, *, check_only=False):
    need(0 < len(payload) <= 16384, "receipt size")
    text = payload.decode("ascii").replace("\r\n", "\n")
    need(text.endswith("\n"), "unterminated receipt")
    lines = text[:-1].split("\n")
    need(len(lines) == (19 if check_only else 94) and lines[-1] == "complete", "length or completion")
    need(lines[0] == f"adapter=10de:2c05 wave=32 gpu_hz={HZ}", "adapter or frequency")
    need(lines[1:5] == [f"t={n} sha256={h}" for n, h in TEXTURES.items()], "texture identity")
    need(lines[5:7] == [f"pipeline={n} bytes={size} sha256={h}"
                         for n, (size, h) in enumerate(PROGRAMS)], "shader identity")
    check_frames(lines[7:18])
    result = dict(log_sha256=digest(payload), gpu_hz=HZ, programs=PROGRAMS,
                  output_sha256=OUTPUT_SHA, mask_counts=input_census(),
                  verified_frames=8 if check_only else 16, pixels_each=PIXELS)
    if not check_only:
        check_frames(lines[-12:-1])
        result["timing"] = measure(lines[18:-12])
    return result


def bounded(path, limit):
    with path.open("rb") as f:
        data = f.read(limit + 1)
    need(0 < len(data) <= limit, f"invalid file size: {path.name}")
    return data


def verify(path, *, archived=False, check_only=False):
    need(not (archived and check_only), "archive is timed")
    result = audit(bounded(path, 16384), check_only=check_only)
    if archived:
        need(result["log_sha256"] == LOG_SHA, "original log digest")
        for name, expected in FILES.items():
            need(digest(bounded(path.parent / name, 1 << 20)) == expected, f"archive: {name}")
    result["archive_verified"] = archived
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--archived", action="store_true", help="pin original timed log and adjacent artifacts")
    group.add_argument("--check-only", action="store_true", help="require a receipt without --time")
    args = parser.parse_args()
    try:
        print(json.dumps(verify(args.log, archived=args.archived, check_only=args.check_only), indent=2))
    except (OSError, ValueError) as error:
        parser.error(str(error))
