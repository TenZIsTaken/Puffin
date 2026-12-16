"""Validate complete grouped b7a8 receipts. Never admit these as game scores."""
import argparse
from collections import Counter
from hashlib import sha256
from itertools import permutations
import json
from math import gcd
from pathlib import Path
import re
from statistics import median

PACK = "9a36eee03458daaf94108b4cd50de8c69be9245b533aad2fba4d3fd22cd20aea"
ORIGINAL = "a8c7ee53a30bfda6b5b0d163c225360e743418b1c46d3e22ecc921eafddf562e"
BATCH = "0226023747d6622ac0083cf4d8f99efefd0adb5aa09d4c744f83c54ae31c614c"
COUNT = "af878b04798adeac130900774bf526d34df2706b0982fc564e552ccc14a15c3f"
TRIPLES = "66c4e2238a854eb9d46416236aeffa2c52b5df7e5cfcd46b388a4654d4f3174b"
ADAPTER = "NVIDIA GeForce RTX 5070 Ti"
GPU_HZ, QPC_HZ = 1_000_000_000, 10_000_000
ARMS = ("direct", "again", "cached", "wide", "group", "burst")
PROFILES = ("plain", "mixed", "short")
# Rows are in original dispatch order. The same masks are used in all
# four bias classes. The short cycle also supplies inactive tail words.
CYCLES = (((4, 10),), tuple((4, m) for m in (0, 15, 5, 10, 1, 2, 4, 8)),
          ((1, 1), (2, 2), (3, 4)))
SOURCE = ((1, 1, 1, 2), (33, 32, 31, 63), (65, 64, 64, 128), (97, 96, 95, 128))
PAIRS = (("again", "direct"), ("wide", "direct"), ("cached", "direct"),
         ("group", "direct"), ("group", "cached"), ("group", "wide"),
         ("burst", "direct"), ("burst", "cached"))
HASHES = re.compile(r"lookup=([0-9a-f]{64}) b0=([0-9a-f]{64}) image=([0-9a-f]{64})")
CLOCK = re.compile(r"q0=([1-9][0-9]{0,19}) q1=([1-9][0-9]{0,19}) "
                   r"t0=([1-9][0-9]{0,19}) t1=([1-9][0-9]{0,19}) image=exact")


def require(condition, error):
    if not condition:
        raise ValueError(error)


class Receipt:
    def __init__(self, text):
        self.rows = text.splitlines()
        self.pos = 0

    def take(self, expected, suffix=None):
        require(self.pos < len(self.rows), f"truncated at row {self.pos + 1}")
        row = self.rows[self.pos]
        self.pos += 1
        if suffix is None:
            require(row == expected, f"row {self.pos}, expected {expected}")
            return None
        match = row.startswith(expected) and suffix.fullmatch(row[len(expected):])
        require(match, f"row {self.pos}, expected {expected} and exact fields")
        return match.groups()


def work(bias, remap, rows):
    """Independently sum each group's primitive and nondegenerate counts."""
    total = active = 0
    for typed in rows:
        selection = (3,) * 4 if typed and remap else range(4)
        for group in selection:
            n = SOURCE[bias][group]
            total += n
            if bias or group >= 2:
                active += n
    return total, active


def states(k, mask):
    return [(mask >> y) & 1 for y in range(k)]


def job_info(i):
    kind, bias = divmod(i, 4)
    cycle = CYCLES[kind]
    rows = [v for k, mask in cycle for v in states(k, mask)] * (96 // len(cycle))
    prev = [0] + rows[:-1]
    changes = sum(a != b for a, b in zip(prev, rows, strict=True))
    seed = work(bias, False, [0])[1]
    body, hits = work(bias, kind, rows)
    last, end = work(bias, kind, rows[-1:])
    return dict(job=i, stream=PROFILES[kind], bias=bias, packets=96, rows=len(rows),
                changes=changes, seed=seed, active=hits, terminal=end, primitives=body + last)


JOBS = tuple(job_info(i) for i in range(12))


def costs(job, arm):
    """Counts inside both clocks. Each switch rebinds PSO, root and table."""
    rows = job["rows"]
    calls, writes = rows, [8] * rows
    switches = 0
    if arm == "cached":
        writes = [8] * job["changes"]
    elif arm == "wide":
        writes = [24, *writes, 8]
        switches = 2
    elif arm == "group":
        calls = 96
        writes = [32] * calls + [8]
        switches = 2
    elif arm == "burst":
        calls = 96
        writes = [32, 8] * calls
        switches = 2 * calls
    return dict(calls=calls + 1, setters=len(writes), words=sum(writes), switches=switches,
                gathered=writes.count(32) * 32, groups=4 * (rows + 1))


def fields(d):
    return " ".join(f"{k}={v}" for k, v in d.items())


def preflight(receipt):
    triples = sha256()
    index = 0
    for bias in range(4):
        for kind, cycle in enumerate(CYCLES):
            for k, mask in cycle:
                total, active = work(bias, kind, states(k, mask))
                row = (f"grid={index} rows={k} mask={mask} remap={int(kind != 0)} "
                       f"triangles={total} nondegenerate={active} ")
                triple = receipt.take(row, HASHES)
                triples.update("".join(triple).encode("ascii"))
                index += 1
    require(triples.hexdigest() == TRIPLES, "unverified grouped oracle")
    receipt.take(f"pack={PACK} original={ORIGINAL} grouped={BATCH} pixel={COUNT}")
    for job in JOBS:
        receipt.take(fields(job))
    receipt.take("cpu=pass jobs=12 gather_patterns=256 rejected=20 traces=72")


def order(sweep, i):
    base = [ARMS[(sweep+i+d) % 6] for d in (0, 1, -1, 2, -2, 3)]
    return base[::-1] if sweep >= 6 else base


def balance(rows):
    require(len(rows) == 6 and all(set(col) == set(ARMS) for col in zip(*rows, strict=True)),
            "slot imbalance")
    pairs = Counter(pair for row in rows for pair in zip(row, row[1:]))
    require(pairs == Counter(permutations(ARMS, 2)), "predecessor imbalance")


def schedule(measure):
    yield "before", 0, range(12)
    if measure:
        for p in range(12):
            yield "measure", p, [(p + i) % 12 for i in range(12)]
    yield "after", 6, range(12)


def prefix(phase, sweep, i, slot, arm):
    job = JOBS[i]
    row = f"phase={phase} sweep={sweep} job={i} slot={slot} arm={arm} " + fields(costs(job, arm))
    if phase == "measure":
        return row + " "
    ms = 512 * (job["rows"] + 1)
    return row + f" ms={ms} primitives={job['primitives']} ps={job['active'] + job['terminal']} image=exact"


def summarize(samples, clock, hz):
    values = [s[clock] for s in samples]
    require(len(values) == 12*4*6, "incomplete profile")
    totals = {a: [0] * 12 for a in ARMS}
    for s in samples:
        totals[s["arm"]][s["sweep"]] += s[clock]
    arms, paired = {}, {}
    for arm, times in totals.items():
        arms[arm] = dict(sweep_ticks=times, median_us=median(times) * 1e6 / hz)
    for a, b in PAIRS:
        ratios = [x / y for x, y in zip(totals[a], totals[b], strict=True)]
        paired[f"{a}_over_{b}"] = dict(median=median(ratios), sweeps=ratios,
                                    blocks=[sum(totals[a][i:i+6]) / sum(totals[b][i:i+6]) for i in (0, 6)])
    return dict(min_ticks=min(values), gcd_ticks=gcd(*values), below_us=sum(t*1_000_000 < hz for t in values),
                arms=arms, paired_duration_ratios=paired)


def by_bias(samples, job):
    """Expose differences otherwise obscured by dense single-pixel overlap."""
    rows = [s for s in samples if s["job"] == job["job"]]
    fragments = job["active"] + job["terminal"]
    result = dict(bias=job["bias"], covered_samples=fragments, primitives=job["primitives"])
    for clock, hz in (("cpu", QPC_HZ), ("gpu", GPU_HZ)):
        values = {a: [s[clock] for s in rows if s["arm"] == a] for a in ARMS}
        require(all(len(ts) == 12 for ts in values.values()), "incomplete paired history")
        result[clock] = {
            "median_us": {a: median(ts) * 1e6 / hz for a, ts in values.items()},
            "paired_duration_ratios": {f"{a}_over_{b}": median(x / y for x, y in
                                       zip(values[a], values[b], strict=True)) for a, b in PAIRS},
        }
    result["direct_gpu_ns_per_covered_sample"] = result["gpu"]["median_us"]["direct"] * 1e3 / fragments
    return result


def device(receipt, measure, detail):
    receipt.take(f"adapter={ADAPTER}")
    receipt.take(f"device=ready gpu_hz={GPU_HZ} qpc_hz={QPC_HZ} sweeps={12 if measure else 0}")
    orders = [[] for _ in JOBS]
    samples, prev_qpc, prev_gpu = [], 0, 0
    for phase, sweep, indices in schedule(measure):
        for i in indices:
            names = order(sweep, i)
            if phase == "measure":
                orders[i].append(names)
            for slot, arm in enumerate(names):
                row = prefix(phase, sweep, i, slot, arm)
                if phase != "measure":
                    receipt.take(row)
                    continue
                q0, q1, t0, t1 = map(int, receipt.take(row, CLOCK))
                require(prev_qpc <= q0 < q1 < 2**63 and q1-q0 < QPC_HZ and
                        prev_gpu <= t0 < t1 < 2**64 and t1-t0 < GPU_HZ, f"clock error row {receipt.pos}")
                prev_qpc, prev_gpu = q1, t1
                samples.append(dict(sweep=sweep, job=i, arm=arm, slot=slot, q0=q0, q1=q1, t0=t0, t1=t1,
                                    cpu=q1-q0, gpu=t1-t0))
    receipt.take("pass mode=measure verified=144 timed=864 pixels=8064 fences=169" if measure else
                 "pass mode=gpu verified=144 timed=0 pixels=1152 fences=25")
    result = dict(adapter=ADAPTER, gpu_hz=GPU_HZ, qpc_hz=QPC_HZ, verified=144, timed=len(samples))
    if measure:
        for rows in orders:
            for start in (0, 6):
                balance(rows[start:start+6])
        for stream in PROFILES:
            sample = [s for s in samples if JOBS[s["job"]]["stream"] == stream]
            job = JOBS[PROFILES.index(stream)*4]
            result[stream] = dict(rows_per_bias=job["rows"], per_bias={arm: costs(job, arm) for arm in ARMS},
                                  individual=[by_bias(sample, j) for j in JOBS if j["stream"] == stream],
                                  cpu=summarize(sample, "cpu", QPC_HZ), gpu=summarize(sample, "gpu", GPU_HZ))
        if detail:
            result["observations"] = samples
    return result


def parse(text, mode, detail=False):
    require(mode in ("cpu", "gpu", "measure"), "invalid mode")
    receipt = Receipt(text)
    preflight(receipt)
    result = dict(mode=mode, score=False, scope="synthetic grouped mesh publication and tiny additive raster",
                  pack=PACK, original=ORIGINAL, batch=BATCH, pixel=COUNT)
    if mode == "cpu":
        receipt.take("pass mode=cpu")
    else:
        result.update(device(receipt, mode == "measure", detail))
    require(receipt.pos == len(receipt.rows), "trailing receipt data")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--mode", choices=("cpu", "gpu", "measure"), default="measure")
    parser.add_argument("--detail", action="store_true")
    args = parser.parse_args()
    try:
        with args.log.open("rb") as f:
            data = f.read(512 * 1024 + 1)
        require(len(data) <= 512 * 1024, "oversized receipt")
        result = parse(data.decode("utf-8-sig"), args.mode, args.detail)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    result["log_sha256"] = sha256(data).hexdigest()
    print(json.dumps(result, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
