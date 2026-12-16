"""Audit sealed heap publication experiments. All times cover 32 selected lists."""

import argparse
from collections import Counter
from hashlib import sha256
from itertools import combinations
import json
from pathlib import Path
import re
from statistics import median
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import translation_copy_reference as trace


ARCHIVE = "0c3374cc9f60256e59ab758b13448d47f93ca45bb701934c2be12b1eeba7c1ee"
INPUT = "a8667a6b1fd7e4e1d61f4402e92b0d7525c78d33b776791b9b91b46852160ac2"
CANONICAL = "dc4ba69b6aa63bbb9f87752a183704f1c77dbe63122fe4fd37bf774fbbc371ba"
EXE = "da8d46a87e710e39c73264c71dd6c25eb09a6dc0a4a2cc766d098c71c0234f6d"
CPU = "f84659bc9bf3b31f69681b3bb4fd11cd65dc628cd80290c84b5b75d8fd2de73b"
IMAGE = "ffc9aef1094f264422bfcf286dbf0072f3d6ebad85b8789fe4fa4692463accf0"
SEED = 20261216
HARDWARE = (0x10DE, 0x2C05, 1_000_000_000, 10_000_000)
GUARD = 65536
WIDTH = 178_242_048 + 2 * GUARD
ARMS = "ABCD"
ORDERS = ("ABDC", "BCAD", "CDBA", "DACB")
U32 = 2**32 - 1
UINT = r"(0|[1-9][0-9]{0,19})"
INT = r"(0|-?[1-9][0-9]{0,9})"
DIGEST = r"([0-9a-f]{64})"


def require(ok, message):
    if not ok:
        raise ValueError(message)


def pinned(data, checksum, name):
    require(re.fullmatch(DIGEST, checksum.lower()) and sha256(data).hexdigest() == checksum.lower(),
            f"{name} SHA-256 mismatch")
    return data


def read(path, checksum, maximum):
    with Path(path).open("rb") as handle:
        data = handle.read(maximum + 1)
    require(0 < len(data) <= maximum, f"size of {path}")
    return pinned(data, checksum, Path(path).name)


def lines(data):
    require(data.endswith(b"\n") and (b"\r" not in data or data.count(b"\r\n") == data.count(b"\n")),
            "mixed endings or incomplete receipt")
    rows = data.replace(b"\r\n", b"\n").decode("ascii").split("\n")[:-1]
    require(all(re.fullmatch(r"[ -~]{1,512}", row) for row in rows), "unexpected record encoding")
    return rows


def align(size):
    return (size + 65535) // 65536 * 65536


def selected(data):
    # The existing Python reader uses reverse paints, independently of the
    # benchmark's active-interval sweep. Also authenticate the full trace.
    pinned(data, ARCHIVE, "archive")
    full = trace.analyze(data)
    require(full["input_blake3"] == INPUT and full["output_blake3"] == CANONICAL and
            (full["first_frame"], full["frames"]) == (3444, 64) and
            [full["totals"][k] for k in ("lists", "batches", "input", "input_bytes")] ==
            [1569, 1748, 37457, 3714590352], "wrong trace or canonical coverage")
    groups = []
    for index, (frame, _, batches) in enumerate(trace.inventories(data)):
        if len(batches) != 1:
            continue
        raw, = batches
        route, _, emitted, canonical = trace.resolve(raw)
        if not isinstance(trace.scatter(raw, emitted), dict):
            continue
        tiny = [r for r in canonical if r.size <= 256]
        if len(tiny) < 64:
            continue
        require(route == "spans" and emitted == canonical and raw[0].dst == 0, "wrong selected path")
        require(all(1 <= r.src <= 4 and r.at + r.size <= WIDTH - 2 * GUARD and
                    r.offset + r.size <= 2**24 for r in raw), "address bounds")
        groups.append((index, frame, raw, canonical, tiny))
    require(len(groups) == 32, "selected batch count")
    return groups


def mix(x):
    # uint32 arrays and Python integers both implement the same permutation.
    x = (x ^ (x >> 16)) * 0x7FEB352D & U32
    x = (x ^ (x >> 15)) * 0x846CA68B & U32
    return x ^ (x >> 16)


def salt(seed, index, rank):
    return seed ^ (index * 0x9E3779B9 & U32) ^ (rank << 24)


def omitted(group, seed):
    # The first independently resolved sparse group supplies the negative
    # control. Derive its exact missing word, including the leading guard.
    index, _, _, _, tiny = group
    for rank in dict.fromkeys(r.src for r in tiny):
        for r in tiny:
            if r.src == rank and r.size > 4:
                pos = (GUARD + r.at + r.size) // 4 - 1
                src = (r.offset + r.size) // 4 - 1
                if mix(salt(seed, index, rank) ^ src) != mix(pos ^ (U32 ^ seed)):
                    return pos
    raise ValueError("negative control cannot be observed")


def image_digest(groups, seed, size=WIDTH):
    # Generate from winning affine mappings, never from C++ image bytes.
    # Bounded chunks avoid holding multiple full-sized intermediate arrays.
    import numpy as np
    image = np.empty(size // 4, dtype="<u4")
    chunk = 1 << 19
    for start in range(0, len(image), chunk):
        end = min(start + chunk, len(image))
        image[start:end] = mix(np.arange(start, end, dtype="<u4") ^ (U32 ^ seed))
    for index, _, _, canonical, _ in groups:
        for r in canonical:
            start = (r.at + GUARD) // 4
            end = start + r.size // 4
            source = np.arange(r.offset // 4, (r.offset + r.size) // 4, dtype="<u4")
            image[start:end] = mix(source ^ salt(seed, index, r.src))
    return sha256(image).hexdigest()


def geometry(groups, seed, image):
    stats = []
    allocation = align(WIDTH) + align(32 * 2048 * 16)
    entries = all_dispatches = input_bytes = 0
    for index, frame, raw, rows, tiny in groups:
        lengths = Counter()
        for r in raw:
            lengths[r.src] = max(lengths[r.src], r.offset + r.size)
            input_bytes += r.size
        allocation += sum(align(n + 2 * GUARD) for n in lengths.values())
        entries += sum((r.size + 16383) // 16384 for r in rows)
        all_dispatches += len({r.src for r in rows})
        stats.append(dict(list=index, frame=frame, original=len(raw), canonical=len(rows),
                          bytes=sum(r.size for r in rows), tiny=len(tiny),
                          tiny_bytes=sum(r.size for r in tiny), groups=len({r.src for r in tiny})))
    totals = {key: sum(row[key] for row in stats) for key in ("original", "canonical", "bytes",
                                                              "tiny", "tiny_bytes", "groups")}
    require(totals == dict(original=12380, canonical=12380, bytes=223253592, tiny=9712,
                           tiny_bytes=876176, groups=34) and input_bytes == 223277784
            and entries == 24580 and all_dispatches == 87, "selection statistics")
    manifest = [f"heap_copy=1 seed={seed} sha256={ARCHIVE} stored_blake3={INPUT} selected=32 guarded_bytes={WIDTH}"]
    manifest += [" ".join(f"{key}={value}" for key, value in row.items()) for row in stats]
    plans = {}
    for arm in ARMS:
        sparse = 0 if arm == "A" else totals["bytes"] if arm == "B" else totals["tiny_bytes"]
        count = 0 if arm == "A" else entries if arm == "B" else totals["tiny"]
        calls = 0 if arm == "A" else all_dispatches if arm == "B" else totals["groups"]
        n = totals["canonical"] if arm == "A" else 0 if arm == "B" else totals["canonical"] - totals["tiny"]
        plans[arm] = dict(copies=n, copy_bytes=totals["bytes"] - sparse, entries=count, shader_bytes=sparse,
                          table_bytes=16 * count, dispatches=calls, copy_lists=32 * (arm in "AC"),
                          direct_lists=32 * (arm != "A"))
        manifest.append(f"plan={arm} " + " ".join(f"{k}={v}" for k, v in plans[arm].items()))
    manifest.append(f"cpu=pass final_sha256={image}")
    return dict(manifest=manifest, negative_word=omitted(groups[0], seed), image=image, plans=plans,
                allocated=dict(upload=allocation, default=align(WIDTH), readback=align(WIDTH) + align(16)),
                selected=stats, totals=totals, input_bytes=input_bytes)


def match(line, pattern, name):
    found = re.fullmatch(pattern, line)
    require(found, f"{name} missing, malformed or out of order")
    return found.groups()


def parse(rows, reference, mode, hardware=HARDWARE, shader=None, luid=None):
    prefix = reference["manifest"]
    require(mode in ("gpu", "time"), "mode")
    samples = 20 if mode == "time" else 0
    require(len(rows) == len(prefix) + 8 + samples and rows[:len(prefix)] == prefix,
            "wrong CPU prefix or device receipt length")
    stream = iter(rows[len(prefix):])
    code, = match(next(stream), "scatter_sha256=" + DIGEST, "scatter shader")
    require(code != "0" * 64 and (shader is None or code == shader.lower()), "scatter shader identity")
    adapter = (f"vendor={UINT} device={UINT} luid_high={INT} luid_low={UINT} gpu_hz={UINT} "
               f"qpc_hz={UINT} upload={UINT} default={UINT} readback={UINT}")
    vendor, device, high, low, hz, qpf, upload, default, readback = map(
        int, match(next(stream), adapter, "adapter and clocks"))
    require((vendor, device, hz, qpf) == tuple(hardware) and (vendor, device, hz, qpf) == HARDWARE,
            "unapproved adapter or counter frequency")
    require(-(2**31) <= high < 2**31 and low <= U32 and (high or low) and
            (luid is None or (high, low) == tuple(luid)), "adapter LUID")
    require(dict(upload=upload, default=default, readback=readback) == reference["allocated"],
            "allocation footprint")
    require(next(stream) == f"negative=pass omitted_dword={reference['negative_word']} changed=1",
            "missing or wrong negative control")
    for arm in ARMS:
        require(next(stream) == f"verified={arm} lists=32 bytes={33 * WIDTH} final_sha256={reference['image']}",
                "wrong arm, checkpoint count or final image")
    raw = []
    if mode == "time":
        for number, order in enumerate((ARMS, *ORDERS), -1):
            for slot, arm in enumerate(order):
                pattern = (f"round={number} slot={slot} arm={arm} record_qpc={UINT} "
                           f"submit_wait_qpc={UINT} gpu_ticks={UINT} checked={WIDTH}")
                rec, wait, gpu = map(int, match(next(stream), pattern, "timing"))
                require(min(rec, wait, gpu) >= 100 and rec + wait < 30 * qpf and gpu <= 30 * hz,
                        "timer range or insufficient resolution")
                # Direct start is issued after t1, terminal fence waited before
                # t2. Allow a tick of uncertainty at each end on both clocks.
                require((gpu - 2) * qpf <= (wait + 2) * hz, "GPU interval outside submit-to-fence")
                us = dict(record=1e6 * rec / qpf, submit_wait=1e6 * wait / qpf,
                          serialized=1e6 * (rec + wait) / qpf, gpu=1e6 * gpu / hz)
                raw.append(dict(round=number, order=order, slot=slot, arm=arm, record_qpc=rec,
                                submit_wait_qpc=wait, gpu_ticks=gpu, sweep_us=us))
    require(next(stream) == f"complete=1 timed={16 if mode == 'time' else 0}", "completion")
    return dict(shader=code, shader_pinned=shader is not None, luid=[high, low], luid_pinned=luid is not None,
                vendor=vendor, device=device, gpu_hz=hz, qpc_hz=qpf,
                warmup=raw[:4], measured=raw[4:])


def interval(values):
    return dict(min=min(values), median=median(values), max=max(values))


def summarize(records):
    require(len(records) == 16 and [(r["round"], r["slot"], r["arm"]) for r in records] ==
            [(i, j, arm) for i, order in enumerate(ORDERS) for j, arm in enumerate(order)], "balance")
    result = {}
    for key in ("record", "submit_wait", "serialized", "gpu"):
        by_arm = {a: [r for r in records if r["arm"] == a] for a in ARMS}
        samples = {a: [r["sweep_us"][key] for r in by_arm[a]] for a in ARMS}
        # Keep resolution sensitivity separate from across-round variation.
        # For serialized QPC the intermediate timestamp cancels exactly.
        uncertainty = 2e6 / (HARDWARE[2] if key == "gpu" else HARDWARE[3])
        pairs = {}
        for control, variant in combinations(ARMS, 2):
            comparisons = list(zip(samples[variant], samples[control], strict=True))
            delta = [v - c for v, c in comparisons]
            percent = [100 * (v / c - 1) for v, c in comparisons]
            leave_out = [median(percent[:i] + percent[i+1:]) for i in range(4)]
            quantization = [
                median(100 * ((v + sign * uncertainty) / (c - sign * uncertainty) - 1) for v, c in comparisons)
                for sign in (-1, 1)
            ]
            first = [v["slot"] < c["slot"] for v, c in zip(by_arm[variant], by_arm[control], strict=True)]
            by_position = [100 * (next(r["sweep_us"][key] for r in by_arm[variant] if r["slot"] == slot) /
                                  next(r["sweep_us"][key] for r in by_arm[control] if r["slot"] == slot) - 1)
                           for slot in range(4)]
            pairs[f"{variant}_vs_{control}"] = dict(
                delta_us=delta, median_delta_us=median(delta), delta_pct=percent, range_pct=interval(percent),
                lower=sum(d < 0 for d in delta), ties=delta.count(0),
                leave_one_round_out_median_pct=interval(leave_out),
                median_pct_two_tick_sensitivity=quantization,
                variant_before_control=first, matched_slot_cross_round_pct=by_position)
        result[key] = dict(sweep_us={a: interval(x) for a, x in samples.items()}, paired=pairs)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", nargs="?", type=Path)
    parser.add_argument("--mode", choices=("cpu", "gpu", "time"), required=True)
    parser.add_argument("--sha256")
    parser.add_argument("--trace", type=Path, required=True)
    parser.add_argument("--cpu", type=Path, required=True)
    parser.add_argument("--cpu-sha256", default=CPU)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--exe-sha256", default=EXE)
    parser.add_argument("--seed", type=int, default=SEED)
    parser.add_argument("--vendor", type=lambda s: int(s, 0), default=HARDWARE[0])
    parser.add_argument("--device", type=lambda s: int(s, 0), default=HARDWARE[1])
    parser.add_argument("--gpu-hz", type=int, default=HARDWARE[2])
    parser.add_argument("--qpc-hz", type=int, default=HARDWARE[3])
    parser.add_argument("--shader-sha256")
    parser.add_argument("--luid", type=int, nargs=2)
    args = parser.parse_args()
    try:
        require(args.seed == SEED and args.exe_sha256.lower() == EXE and args.cpu_sha256.lower() == CPU,
                "not the frozen heap-copy-02 build")
        require((args.log is None and args.sha256 is None) if args.mode == "cpu" else
                (args.log is not None and bool(args.sha256)), "device modes require a receipt and --sha256")
        read(args.exe, EXE, 4 << 20)
        cpu = lines(read(args.cpu, CPU, 32768))
        groups = selected(read(args.trace, ARCHIVE, 1374336))
        image = image_digest(groups, args.seed)
        require(image == IMAGE, "independent guarded CPU image")
        ref = geometry(groups, args.seed, image)
        require(cpu == ref["manifest"], "independent CPU replay")
        report = dict(mode=args.mode, score=False, seed=args.seed, cpu_sha256=CPU, exe_sha256=EXE,
                      trace_sha256=ARCHIVE, input_blake3=INPUT, canonical_blake3=CANONICAL,
                      reference={k: v for k, v in ref.items() if k != "manifest"},
                      scope=[
                          "Excluded diagnostic. Selected geometry with synthetic bytes and cross-list ownership.",
                          "Pinned external executable, CPU and receipt files do not attest process provenance.",
                          "One sweep is 32 whole selected lists. GPU overlaps host submission and waiting.",
                          "Four paired rounds support screening only. Ranges and omitted-round sensitivity are descriptive.",
                          "Matched-slot pairs cross rounds. No independent repeats, A/A, confidence interval or gameplay estimate.",
                      ])
        if args.mode != "cpu":
            rows = lines(read(args.log, args.sha256, 65536))
            report["log_sha256"] = args.sha256.lower()
            report["device"] = parse(rows, ref, args.mode, (args.vendor, args.device, args.gpu_hz, args.qpc_hz),
                                     args.shader_sha256, args.luid)
            if args.mode == "time":
                report["summary"] = summarize(report["device"]["measured"])
        print(json.dumps(report, indent=2, allow_nan=False))
    except (ValueError, OSError, ImportError) as e:
        parser.error(str(e))


if __name__ == "__main__":
    main()
