"""Verify the synthetic object-mirror replay and compare complete six-drain passes.

Capture both output streams in order. Each file must contain exactly one
successful invocation. The scope is the standalone copy queue fixture.
"""

import argparse
from collections import Counter
from functools import lru_cache
import hashlib
from itertools import groupby
import json
from pathlib import Path
import random
import re
from statistics import median
import struct


ARMS = ("direct", "split", "barrier", "fixed")
ORDERS = ("0132", "1203", "2310", "3021")
PROFILES = ("repeat", "sparse", "dense", "mixed")
COUNTS = ("patch_calls", "patch_bytes", "direct_calls", "direct_bytes",
          "device_calls", "device_bytes", "executes", "barriers")
CLOCKS = ("cpu_ns", "thread_cycles", "copy_ticks")
LENGTHS = (4099, 65535, 65536, 65537, 131209, 262131, 262144, 393469, 524288,
           786433, 786432, 1048576, 1048655, 1572864, 2097159, 3145728, 4194441)
EPOCHS = 6
MAX_LOG = 512 * 1024
U64 = 2**64 - 1
U32 = 2**32 - 1


def require(condition, message):
    if not condition:
        raise ValueError(message)


def _mt(seed):
    # CPython uses the same twist/tempering but a different default seeder.
    # Supply the 624 words of the single-integer C++ initialization directly.
    words = [seed]
    for i in range(1, 624):
        x = words[-1]
        words.append((1812433253 * (x ^ (x >> 30)) + i) & U32)
    rng = random.Random(0)
    rng.setstate((3, tuple(words + [624]), None))
    return rng


def _events(seed, profile):
    rng = _mt(seed)
    drains = [[] for _ in range(EPOCHS)]
    for i, n in enumerate(LENGTHS):
        # Consume a whole word even for a one-byte tail.
        data = rng.randbytes((n + 3) // 4 * 4)[:n]
        for epoch, events in enumerate(drains):
            if epoch == 0 and i == 4:
                events.append((i, b"\xee" * n + bytes(196608 - n), False))
            mode = (i + epoch) % 4 if profile == "mixed" else PROFILES.index(profile)
            if epoch and mode == 2:
                data = data.translate(bytes(b ^ (2 * epoch + 1) for b in range(256)))
            elif epoch and mode:
                changed = bytearray(data)
                if mode == 1:
                    changed[0] ^= 128
                    changed[-1] ^= 1
                    changed[rng.getrandbits(32) % n] ^= 0x24
                    if epoch == 3:
                        for k in range(32768, n, 32768):
                            changed[k] ^= 64
                else:
                    for _ in range(90):
                        changed[rng.getrandbits(32) % n] ^= 0x21
                data = bytes(changed)
            if profile == "mixed" and epoch == 2 and i == 13:
                events.append((i, b"\x94" * n, False))
            fault = profile == "mixed" and epoch == 3 and i == 14
            events.append((i, bytes(n) if fault else data, fault))
    for events in drains:
        events.sort(key=lambda e: e[0] % 5)
        for j in range(1, len(events)):
            if events[j - 1][0] == events[j][0]:
                events.append(events.pop(j))
                break
    return drains


def _dirty(old, new):
    return [k for k in range(0, len(new), 4096) if old[k:k+4096] != new[k:k+4096]]


def _patch(old, new):
    starts = _dirty(old, new)
    if not starts:
        return 0, 0
    holes = [b - a - 4096 for a, b in zip(starts, starts[1:]) if b - a > 8192]
    cuts = sorted(holes, reverse=True)[:7]
    size = min(starts[-1] + 4096, len(new)) - starts[0] - sum(cuts)
    return 1 + len(cuts), size


def _fixed(first, data):
    dirty = set(_dirty(first, data))
    # Consecutive dirty quanta share an upload. Clean ones use the device.
    runs = Counter(kind for kind, _ in groupby(k in dirty for k in range(0, len(data), 4096)))
    host = sum(min(4096, len(data) - k) for k in dirty)
    if sum(runs.values()) > 16 or 4 * host >= 3 * len(data):
        return 1, len(data), 0, 0
    return runs[True], host, runs[False], len(data) - host


@lru_cache(maxsize=16)
def _reference(seed, profile):
    """Return just the digest and immutable forecasts. Never cache payloads."""
    digest = hashlib.sha256()
    first, latest = {}, {}
    forecasts = []
    for events in _events(seed, profile):
        digest.update(struct.pack("<I", len(events)))
        counts = Counter(i for i, _, _ in events)
        lengths = {}
        for i, data, fault in events:
            digest.update(struct.pack("<III", i, len(data), fault))
            digest.update(data)
            lengths[i] = max(lengths.get(i, 0), len(data))
        total = sum(lengths.values())
        baseline = (0, 0, len(lengths), total, 0, 0, 1, 0)
        # The two mutable arms have identical copies and differing ordering.
        mutable = [0] * 6
        fixed = [0] * 6
        for i, data, fault in events:
            n = lengths.pop(i, None)
            if n is None:
                continue
            if fault or counts[i] != 1 or n < 65536 or n != LENGTHS[i]:
                for v in (mutable, fixed):
                    v[2] += 1
                    v[3] += n
                continue
            if i not in first:
                first[i] = data
                for v in (mutable, fixed):
                    v[0] += 1
                    v[1] += n
                fixed[4] += 1
                fixed[5] += n
            else:
                calls, size = _patch(latest[i], data)
                mutable[0] += calls
                mutable[1] += size
                for k, value in enumerate(_fixed(first[i], data), 2):
                    fixed[k] += value
            mutable[4] += 1
            mutable[5] += n
            latest[i] = data
        require(all(v[3] + v[5] == total for v in (mutable, fixed)), "internal coverage mismatch")
        patch = int(bool(mutable[0]))
        forecasts.append((len(events), baseline, (*mutable, 1 + patch, 0),
                          (*mutable, 1, patch), (*fixed, 1, int(bool(fixed[0])))))
    return digest.hexdigest(), tuple(forecasts)


def _row(line, tag, fields):
    parts = line.split(" ")
    require(parts[0] == tag and len(parts) == len(fields) + 1, f"expected {tag} with all fields")
    out = {}
    for key, item in zip(fields, parts[1:]):
        name, eq, value = item.partition("=")
        require(eq and name == key and value, f"missing or unordered {tag} field {key}")
        if key in ("profile", "sha256", "arm", "mode", "queue"):
            out[key] = value
        elif key == "luid_high":
            require(re.fullmatch(r"0|-?[1-9][0-9]{0,9}", value) and -2**31 <= int(value) < 2**31,
                    "invalid device LUID")
            out[key] = int(value)
        else:
            require(re.fullmatch(r"0|[1-9][0-9]{0,19}", value) and int(value) <= U64, f"bad integer {key}")
            out[key] = int(value)
    return out


def _passes(rows, frequency):
    result = {}
    for arm in ARMS:
        sums = []
        selected = [r for r in rows if r["arm"] == arm]
        for p, group in groupby(selected, lambda r: r["pass"]):
            group = list(group)
            require([g["epoch"] for g in group] == list(range(EPOCHS)), "incomplete arm pass")
            s = {key: sum(r[key] for r in group) for key in CLOCKS}
            sums.append({**s, "position": group[0]["position"], "pass": p,
                         "copy_ns": s["copy_ticks"] * 10**9 / frequency})
        med = {k: median(s[k] for s in sums) for k in CLOCKS}
        med["copy_ns"] = med["copy_ticks"] * 10**9 / frequency
        result[arm] = dict(passes=sums, median=med)
    base = result["direct"]["median"]
    for summary in result.values():
        summary["median_ratio_to_direct"] = {k: summary["median"][k] / base[k] for k in CLOCKS}
    return result


def parse(raw, *, mode="measure", seed=None, blocks=None, hz=None):
    """Validate one complete stdout+stderr transcript. Raise ValueError on any discrepancy."""
    require(mode in ("cpu", "gpu", "measure"), "invalid mode")
    require(len(raw) <= MAX_LOG and raw.endswith(b"\n"), "oversized or incomplete log")
    text = raw.decode("utf-8-sig").replace("\r\n", "\n")
    lines = text[:-1].split("\n")
    require(len(lines) <= 1260 and all(s and len(s) <= 512 and s.isprintable() for s in lines),
            "malformed lines")
    end = _row(lines[-1], "pass", ("mode", "seed", "cpu_drains", "gpu_drains", "samples", "coarse_samples"))
    require(end["mode"] == mode and end["cpu_drains"] == 96 and not end["coarse_samples"], "mode or coverage")
    require(end["seed"] <= U32 and (seed is None or seed == end["seed"]), "wrong seed")
    seed = end["seed"]
    n = end["samples"]
    require(n in ((384, 768, 1152) if mode == "measure" else (0,)), "unbalanced sample count")
    require(blocks is None or blocks == n // 384, "wrong block count")
    require(end["gpu_drains"] == (0 if mode == "cpu" else 96 + n), "wrong GPU coverage")
    require(len(lines) == 101 + n + (0 if mode == "cpu" else 2), "missing or extra rows")
    stream = iter(lines[:-1])
    device = None
    if mode == "cpu":
        require(hz is None, "no device in CPU mode")
    else:
        header = next(stream)
        adapter = header.removeprefix("adapter=")
        require(header != adapter and 0 < len(adapter) <= 128 and adapter.strip() == adapter, "adapter header")
        device = _row(next(stream), "device", ("vendor", "device", "luid_high", "luid_low", "queue", "timestamp_hz"))
        require(0 < device["vendor"] <= U32 and 0 < device["device"] <= U32 and device["luid_low"] <= U32
                and (device["luid_low"] or device["luid_high"]) and device["queue"] == "copy", "invalid copy device")
        device["adapter"] = adapter
        frequency = device["timestamp_hz"]
        require((0 < frequency <= U64 // 30 if n else frequency == 0)
                and (hz is None or frequency == hz), "invalid or unexpected timestamp frequency")
    profiles = {}
    observations = []
    for name in PROFILES:
        head = _row(next(stream), "synthetic", ("profile", "seed", "sha256", "objects", "allocation_bytes", "drains"))
        require(head["profile"] == name and head["seed"] == seed and head["objects"] == 17
                and head["allocation_bytes"] == 16973824 and head["drains"] == EPOCHS, "wrong synthetic stream")
        digest, forecast = _reference(seed, name)
        require(head["sha256"] == digest, f"{name} input SHA-256 mismatch")
        plans = {}
        totals = {}
        for index, arm in enumerate(ARMS, 1):
            plans[arm] = []
            for epoch, control in enumerate(forecast):
                row = _row(next(stream), "verified_plan", ("profile", "arm", "epoch", "events", *COUNTS))
                require((row["profile"], row["arm"], row["epoch"], row["events"]) == (name, arm, epoch, control[0]),
                        "wrong plan order or event count")
                require(tuple(row[k] for k in COUNTS) == control[index], f"{name} {arm} epoch {epoch} plan mismatch")
                plans[arm].append(row)
            total = {k: sum(r[k] for r in plans[arm]) for k in COUNTS}
            totals[arm] = dict(total, staging_bytes=total["patch_bytes"] + total["direct_bytes"],
                               public_bytes=total["direct_bytes"] + total["device_bytes"])
        entry = dict(input=head, plans=plans, per_pass=totals)
        profiles[name] = entry
        if not n:
            continue
        start = len(observations)
        for p in range(1, 1 + n // 96):
            for pos, digit in enumerate(ORDERS[(p - 1) % 4]):
                arm = ARMS[int(digit)]
                for epoch, planned in enumerate(plans[arm]):
                    row = _row(next(stream), "sample", ("profile", "pass", "position", "arm", "epoch",
                                                         *CLOCKS, "coarse", *COUNTS))
                    require(tuple(row[k] for k in ("profile", "pass", "position", "arm", "epoch"))
                            == (name, p, pos, arm, epoch), "unexpected sample order")
                    require(all(row[k] == planned[k] for k in COUNTS), "measured commands differ from controls")
                    require(0 < row["cpu_ns"] < 2**63 and row["thread_cycles"] > 0 and not row["coarse"]
                            and 32 <= row["copy_ticks"] <= 30 * frequency, "unusable CPU or GPU timing")
                    observations.append(row)
        entry["timing"] = _passes(observations[start:], frequency)
    require(len(observations) == n and next(stream, None) is None, "incomplete samples")
    return dict(scope="Synthetic copy-queue fixture only. No gameplay or parity inference.",
                log_sha256=hashlib.sha256(raw).hexdigest(), certificate=end, device=device,
                profiles=profiles, observations=observations)


def analyze(path, **expected):
    with Path(path).open("rb") as file:
        return parse(file.read(MAX_LOG + 1), **expected)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--mode", choices=("cpu", "gpu", "measure"), default="measure")
    parser.add_argument("--seed", type=int)
    parser.add_argument("--blocks", type=int, choices=(1, 2, 3))
    parser.add_argument("--hz", type=int)
    args = parser.parse_args()
    try:
        output = analyze(args.log, mode=args.mode, seed=args.seed, blocks=args.blocks, hz=args.hz)
        print(json.dumps(output, indent=2, allow_nan=False))
    except (ValueError, OSError) as exc:
        parser.error(str(exc))
