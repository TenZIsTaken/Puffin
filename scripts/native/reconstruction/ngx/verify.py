"""Verify a private two-frame comparison log. Retain all measured rows."""
import argparse
import hashlib
import json
from pathlib import Path
import re
from statistics import median

BASE = "b3e7f63164ca3a9641b7cd2732acbde3fedb580c0d3976b408396e147e2f18d9"
ORDER = "ABBA BAAB AAAA BAAB ABBA AAAA BAAB ABBA AAAA ABBA BAAB AAAA".split()
SIZES = [13148160]*3 + [3287040, 1643520, 29491200, 29491200]
PLANE = re.compile(r"control=(\d) t=(\d) plane=(\d) bytes=(\d+) sha256=([0-9a-f]{64})")
ROW = re.compile(r"sample round=(\d+) slot=(\d) arm=([AB]) frame=([01]) ticks=(\d+,\d+,\d+,\d+) matched=7")


def require(ok, failure):
    if not ok:
        raise ValueError(failure)


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def paired(by_round):
    # Compare the mean of two equal-arm observations at the outer slots
    # with the two inner ones. For duplicate controls orient as ABBA.
    pairs, controls = [], []
    arms = {"A": [], "B": []}
    for control, values in zip(ORDER, by_round, strict=True):
        left = sum(values[::3])
        right = sum(values[1:3])
        if control == "AAAA":
            controls.append((right/left-1)*100)
            continue
        for arm, v in zip(control, values, strict=True):
            arms[arm].append(v)
        pairs.append(((right/left if control == "ABBA" else left/right)-1)*100)
    return dict(medians_us={k: median(v) for k, v in arms.items()},
                paired_percent=pairs, duplicate_percent=controls,
                median_percent=median(pairs), max_duplicate_deviation=max(map(abs, controls)),
                wins=sum(d < 0 for d in pairs),
                extrema_us=[min(map(min, by_round)), max(map(max, by_round))])


def analyze(raw):
    lines = raw.replace(b"\0", b"").decode("utf8", "replace").splitlines()
    require(lines[-2:] == ["synthetic=pass controls=4 feature_instances=8 frames=16 planes_compared=56",
                          "timing=pass blocks=12 frames=96 planes_compared=672"], "completion")
    require(sum(x.startswith("adapter=") for x in lines)==1 and
            "adapter=10de:2c05 wave=32 gpu_hz=1000000000" in lines, "device")
    require(not any(x.startswith(("rejected ", "queue completion failed ", "different bytes=")) for x in lines),
            "rejected run")
    relevant = [x for x in lines if x.startswith(("control=", "begin_timing", "sample "))]
    require(len(relevant)==56+1+96 and relevant[56]=="begin_timing seed=20261216 hz=1000000000", "counts or seed")
    hashes = []
    for i, line in enumerate(relevant[:56]):
        m = PLANE.fullmatch(line)
        expected = (i//14, i//7%2, i%7, SIZES[i%7])
        require(m and tuple(map(int, m.groups()[:4]))==expected, "preflight order or size")
        hashes.append(m[5])
    require(sha("".join(hashes).encode()) == BASE, "preflight outputs")
    previous = 0
    rows = []
    for i, line in enumerate(relevant[57:]):
        m = ROW.fullmatch(line)
        r, slot, frame = i//8, i//2%4, i%2
        require(m and (int(m[1]), int(m[2]), m[3], int(m[4]))==(r, slot, ORDER[r][slot], frame),
                "measurement order")
        ticks = list(map(int, m[5].split(",")))
        require(previous < ticks[0] < ticks[1] < ticks[2] < ticks[3] < 2**64-1, "clock")
        previous = ticks[-1]
        rows.append(dict(guide=(ticks[1]-ticks[0])/1000, rr=(ticks[2]-ticks[1])/1000,
                         rcas=(ticks[3]-ticks[2])/1000, total=(ticks[3]-ticks[0])/1000))
    def summarize(frame):
        return {k: paired([[rows[8*r+2*slot+frame][k] for slot in range(4)] for r in range(12)])
                for k in rows[0]}
    return dict(score=False, synthetic=True, log_sha256=sha(raw), order=ORDER,
                primary_history=summarize(1), reset=summarize(0), rows_us=rows)


if __name__=="__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("log", type=Path)
    ap.add_argument("--sha256", required=True)
    ap.add_argument("--exe", type=Path, required=True)
    ap.add_argument("--exe-sha256", required=True)
    ap.add_argument("--status", type=int, required=True)
    args = ap.parse_args()
    raw = args.log.read_bytes()
    require(args.status==0 and sha(raw)==args.sha256 and sha(args.exe.read_bytes())==args.exe_sha256,
            "failed process or changed inputs")
    print(json.dumps(dict(analyze(raw), exe_sha256=args.exe_sha256), indent=2))
