"""Verify mesh binding receipts and retain every real and positional control observation."""

import argparse
from collections import defaultdict
import hashlib
import json
from pathlib import Path
import re
from statistics import mean, median

CPU_SHA256 = "27af36b1986fcbb90c91171401cfb29d33258db19a65d4591e2f04fda04bc069"
ORDERS = ("ABC", "CBA", "BCA", "ACB", "CAB", "BAC")
JOBS = (520,) * 64 + (2621448,) * 11 + (24584,) * 8
TOTAL = sum(JOBS) * 3
WORDS = 24584 * 3 * 4
NUMBER = r"(?:0|[1-9][0-9]{0,19})"
CLOCK = re.compile(r"adapter=10de:2c05 wave=32 gpu_hz=(" + NUMBER + ")")
QPC = re.compile(r"qpc_hz=(" + NUMBER + ") controls=matched")
BLOCK = re.compile(
    r"domain=([01]) block=([0-9]{1,2}) null=([01]) order=([ABC]{3}) arms=([ABC]{3}) "
    r"fence=([0-9]{1,3}) verified_words=([0-9]+) ticks=("
    + ",".join([NUMBER] * 6) + ") pack=(" + ",".join([NUMBER] * 4) + ")"
)


def require(test, message):
    if not test:
        raise ValueError(message)


def number(s):
    x = int(s)
    require(0 <= x < 2**64, "counter range")
    return x


def cpu(lines):
    require(len(lines) == 91, "CPU line count")
    digests = []
    for n, words in enumerate(JOBS):
        prefix = f"oracle={n} words={words} sha256="
        line = lines[7 + n]
        require(line.startswith(prefix) and re.fullmatch("[0-9a-f]{64}", line[len(prefix):]), "oracle")
        digests.append(line[len(prefix):])
    require(len(set(digests)) == len(JOBS) - 1 and digests[73] == digests[74],
            "unexpected control collision")
    canonical = ("\r\n".join(lines) + "\r\n").encode("ascii")
    require(hashlib.sha256(canonical).hexdigest() == CPU_SHA256,
            "different shaders, input bytes, CPU coverage or oracle")
    return digests


def paired(rows, numerator, denominator):
    changes = []
    orders = defaultdict(list)
    for row in rows:
        times = row["us_per_dispatch"]
        pct = 100 * (times[numerator] / times[denominator] - 1)
        changes.append(pct)
        orders[row["order"]].append(pct)
    return {
        "median_percent": median(changes),
        "lower": sum(x < 0 for x in changes),
        "equal": sum(x == 0 for x in changes),
        "max_abs_percent": max(abs(x) for x in changes),
        "by_order_percent": dict(orders),
    }


def summary(rows, control):
    selected = [r for r in rows if r["null"] == control]
    require(len(selected) == 12 and all(sum(r["order"] == s for r in selected) == 2
                                       for s in ORDERS), "order balance")
    result = {}
    if control:
        durations = [median(r["us_per_dispatch"][r["order"][i]] for r in selected)
                     for i in range(3)]
        require(max(durations) <= min(durations) * 1.35, "all-original position skew")
        result["physical_position_medians_us"] = durations
    for arm in "ABC":
        samples = [r["us_per_dispatch"][arm] for r in selected]
        result[arm] = {"median_us": median(samples), "mean_us": mean(samples), "maximum_us": max(samples)}
    for pair in ("BA", "CA", "CB"):
        result[pair] = paired(selected, *pair)
    if not control:
        packing = [x for r in selected for x in r["cpu_pack_us"]]
        result["cpu_pack"] = {"median_us": median(packing), "maximum_us": max(packing),
                              "samples": len(packing)}
    return result


def device(lines, digests):
    require(len(lines) == 2 + len(JOBS) + 1 + 48 + 1, "device receipt length")
    clock = CLOCK.fullmatch(lines[0])
    qpc = QPC.fullmatch(lines[1])
    require(clock and qpc, "adapter or clock")
    hz, frequency = number(clock[1]), number(qpc[1])
    require(hz and frequency, "clock frequency")
    for n, size in enumerate(JOBS):
        groups = 1 if n < 75 else 48
        expected = (f"checked={n} order={ORDERS[n % 6]} fence={n + 2} invocations={128*groups} "
                    f"primitives={groups} verified_words={size*3} sha256={digests[n]}")
        require(lines[2+n] == expected, f"preflight {n}")
    require(lines[2 + len(JOBS)] == f"preflight_words={TOTAL} complete=1", "incomplete preflight")
    rows = [[], []]
    previous = 0
    for seq, line in enumerate(lines[3 + len(JOBS):-1]):
        m = BLOCK.fullmatch(line)
        require(m, "timing row syntax")
        block, slot = divmod(seq, 4)
        domain = (slot // 2) ^ (block % 2)
        null = bool((slot % 2) ^ (block // 6) ^ domain)
        order = ORDERS[(block + 3 * domain) % 6]
        require(m.groups()[:7] == (str(domain), str(block), str(int(null)), order,
                                    "AAA" if null else order, str(seq + len(JOBS) + 2), str(WORDS)),
                f"schedule, word count or fence mismatch at row {seq}")
        stamps = list(map(number, m[8].split(",")))
        qpc_ticks = list(map(number, m[9].split(",")))
        require(not null or not any(qpc_ticks), "unexpected publication on control")
        elapsed = {}
        for i, label in enumerate(order):
            start, end = stamps[2*i:2*i+2]
            require(previous <= start < end, "invalid timestamp ordering or width")
            elapsed[label] = (end - start) * 1e6 / (4 * hz)
            previous = end
        rows[domain].append({
            "sequence": seq, "block": block, "order": order, "null": null,
            "gpu_timestamps": stamps, "us_per_dispatch": elapsed, "cpu_ticks": qpc_ticks,
            "cpu_pack_us": [] if null else [x * 1e6 / frequency for x in qpc_ticks],
        })
    require(lines[-1] == f"timed_words={48 * WORDS} blocks=48 draws=576 complete=1", "completion")
    return {
        "scope": "synthetic mesh access and binding only",
        "cpu_sha256": CPU_SHA256, "gpu_hz": hz, "qpc_hz": frequency,
        "preflight_words": TOTAL, "timed_words": WORDS * 48,
        "domains": {
            name: {"candidate": summary(samples, False), "all_A_positions": summary(samples, True),
                   "observations": samples}
            for name, samples in zip(("eight", "divergent"), rows)
        },
    }


def verify(raw, cpu_only=False):
    require(0 < len(raw) <= 200_000 and raw.endswith(b"\n"), "truncated or oversized input")
    text = raw.decode("ascii").replace("\r\n", "\n")
    require("\r" not in text, "invalid newline")
    lines = text[:-1].split("\n")
    digests = cpu(lines[:91])
    if cpu_only:
        require(len(lines) == 91, "unexpected device work")
        return {"cpu_sha256": CPU_SHA256, "cases": len(digests)}
    report = device(lines[91:], digests)
    report["log_sha256"] = hashlib.sha256(raw).hexdigest()
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--cpu", action="store_true")
    args = parser.parse_args()
    print(json.dumps(verify(args.log.read_bytes(), args.cpu), indent=2))
