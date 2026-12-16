"""Audit a complete --measure run of native/select-raw. Keep every sample."""
from collections import defaultdict
from hashlib import sha256
import json
from pathlib import Path
import re
from statistics import median, fmean
import sys


ORDERS = ((0, 1, 2), (1, 2, 0), (2, 0, 1), (2, 1, 0), (1, 0, 2), (0, 2, 1))
ARMS = ("control", "candidate", "native")
VERIFIED = ("exact_frames=48 pixels_each=32768 sha256="
            "8bf21b099d50d52ba43852196d846f7a35e38248c3c2510817c1882ca0578beb")
CONTROL = "2e8a2ff4ff64d0f06d32dfd6e72514e43333fe12710532c66fc09fa2c4dd7676"
CANDIDATE = "dda33279e106295ac3a41d1b405e2228c143bcaf55992cffcd54ec40d7810a04"
HEADER = re.compile(r"adapter=10de:2c05 wave=32 gpu_hz=([1-9][0-9]+)")
NATIVE = re.compile(r"pipeline=2 bytes=([1-9][0-9]*) sha256=([0-9a-f]{64})")
ROW = re.compile(r"block=(\d) slot=(\d+) case=(\d+) arm=(\d) draws=32 from=(\d+) to=(\d+)")


def need(test, reason):
    if not test:
        raise ValueError(reason)


def describe(values):
    return dict(n=len(values), low=min(values), median=median(values),
                mean=fmean(values), high=max(values))


def audit(payload):
    lines = payload.decode("ascii").splitlines()
    need(len(lines) == 8 + 48 * 6, "length")
    need(lines[0] == "cpu_pixels=524288 exact_uint4=1", "CPU")
    header = HEADER.fullmatch(lines[1])
    need(header, "device")
    hz = int(header[1])
    need(lines[2] == f"pipeline=0 bytes=13998 sha256={CONTROL}", "control")
    need(lines[3] == f"pipeline=1 bytes=5222 sha256={CANDIDATE}", "candidate")
    native = NATIVE.fullmatch(lines[4])
    need(native and native[2] not in (CONTROL, CANDIDATE), "reference")
    need(lines[5] == lines[-2] == VERIFIED and lines[-1] == "complete", "images")
    times = {}
    last = 0
    for i, line in enumerate(lines[6:-2]):
        row = ROW.fullmatch(line)
        need(row, "sample")
        block, slot, case, arm, start, end = map(int, row.groups())
        need((block, slot) == divmod(i, 48), "order")
        need(case == (slot // 3 + 5 * block) % 16 and arm == ORDERS[block][slot % 3], "schedule")
        need(last <= start < end, "clock")
        last = end
        times[block, case, arm] = (end - start) * 1e6 / hz / 32
    need(len(times) == 288, "coverage")
    groups = {}
    # 0..7 are full gathers. 8..10 include partial views, 11..13 all zero,
    # 14..15 start outside the view and wrap into it.
    for name, members in (("interior", range(8)), ("partial", range(8, 11)),
                          ("outside", range(11, 14)), ("wrap", range(14, 16))):
        samples, ratios = defaultdict(list), defaultdict(list)
        for b in range(6):
            sums = []
            for a, key in enumerate(ARMS):
                batch = [times[b, n, a] for n in members]
                samples[key].extend(batch)
                sums.append(sum(batch))
            ratios["candidate_control"].append(sums[1] / sums[0])
            ratios["candidate_native"].append(sums[1] / sums[2])
        groups[name] = dict(us_per_draw={k: describe(v) for k, v in samples.items()},
                            block_ratios=dict(ratios))
    return dict(log_sha256=sha256(payload).hexdigest(), hz=hz,
                native_bytes=int(native[1]), native_sha256=native[2], groups=groups)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: translation_select_timing.py LOG")
    print(json.dumps(audit(Path(sys.argv[1]).read_bytes()), indent=2))
