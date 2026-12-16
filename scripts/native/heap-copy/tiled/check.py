"""Authenticate the BDEF DIRECT-only screen from the original sealed PFCP0001."""

import argparse
from collections import Counter
from hashlib import sha256
from itertools import combinations
import json
from pathlib import Path
from statistics import median
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import verify as base
from verify import DIGEST, INT, UINT, WIDTH, match, require

EXE = "569d2c8360d772c0a277d8c39b2c771148e2f73c5a53b5cd95ec314742e12d21"
INTEGRATED_EXE = "44f351a2372609d7db5d11bded37efd6ae88bab9423499c7f6170ee2af934077"
INTEGRATED_SHADER = "87165b70e5a2dac5afabb29cfe03a6b99f9e4d37e8cbfcfe1163fa47122b5d51"
CPU = "1fcc8d546aa44e8bb7ee456e8a6ced6f46ed8f14583494e9da2c783d2920ce03"
ARMS = "BDEF"
ORDERS = ("BDFE", "DEBF", "EFDB", "FBED")
DIAGNOSTIC = "89f3a0c9bfeedcb757626c05d5a37fdbf9c86fc32daa02322c468e1f3acd26bd"
CODE = {
    "scalar": "24e88d453e0f71db186b1026474f5071ba2ac31f9ee94a17af57eb9891097b8f",
    "e": "7e784bb2cad838f4f5d50dd0c3ac95e0035ee3e885d157b40be3f1afec53898a",
    "root": "e6b081ee5a62ef173b27396f88a6a5e2a1333d80ecb5999bc8f4d84389371398",
    "f": "edd829e556f5606509a73597734fd979ac3abb8a9d99693dd8616deceaff2917",
}


def fields(values):
    return " ".join(f"{k}={v}" for k, v in values.items())


def device_lines(data, cpu_rows):
    """Only the exact private compiler diagnostic at the F PSO boundary.

    The hash covers all three complete path-bearing message lines, their
    CRLFs and the trailing blob terminator printed by the frozen fixture.
    No matching on warnings in general and no trimming of other bytes.
    """
    rows = data.split(b"\r\n")
    start = cpu_rows + 4
    require(len(rows) > start + 3 and rows[start - 1] == b"packed_root_sha256=" + CODE["root"].encode()
            and rows[start + 3] == b"\x00kernel=F sha256=" + CODE["f"].encode(), "F compiler boundary")
    block = b"\r\n".join(rows[start:start + 3]) + b"\r\n\x00"
    require(len(block) == 398 and sha256(block).hexdigest() == DIAGNOSTIC, "F diagnostic changed")
    prefix = b"\r\n".join(rows[:start]) + b"\r\n"
    return base.lines(prefix + data[len(prefix) + len(block):])


def vector_plan(groups):
    """Count from independent last writers. A partial final chunk stays bulk
    in F, while E tests each split chunk's length against the small limit."""
    stats = {a: Counter() for a in "EF"}
    tail, lists = None, []
    for index, frame, original, rows, tiny in groups:
        rank_end = Counter()
        for r in original:
            rank_end[r.src] = max(rank_end[r.src], r.offset + r.size)
        require(rank_end[1] > 0, "rank 1 fallback")
        total = 0
        for r in rows:
            require(1 <= r.src <= 4 and r.size and not (r.at | r.offset | r.size) % 4 and
                    r.offset + r.size <= rank_end[r.src] and r.at + r.size <= WIDTH - 2 * base.GUARD,
                    "tile alignment or bounds")
            complete, last = divmod(r.size // 4, 4096)
            total += complete + bool(last)
            for arm in "EF":
                record = stats[arm]
                record["vectors"] += 1024 * complete
                wide = 0
                if last:
                    if (last <= 64 if arm == "E" else r.size <= 256):
                        record["scalar_words"] += last
                    else:
                        wide, scalar = divmod(last, 4)
                        record["vectors"] += wide
                        record["scalar_words"] += scalar
                        record["tails"] += bool(scalar)
                        if arm == "F":
                            record["vacant_tiles"] += (4096 - last) // 1024
                if (r.at | r.offset) % 16:
                    record["unaligned_vectors"] += 1024 * complete + wide
            if tail is None and r.size > 256 and last % 4:
                word = (base.GUARD + r.at + r.size) // 4 - 1
                source = (r.offset + r.size) // 4 - 1
                target = base.mix(base.salt(base.SEED, index, r.src) ^ source)
                if target != base.mix(word ^ (base.SEED ^ base.U32)):
                    tail = dict(list=index, words=last, omitted_dword=word, changed=1)
        bulk = total - len(tiny)
        count = (len(tiny) + 3) // 4 + 4 * bulk
        require(0 < total <= 2048 and bulk >= 0 and 0 < count <= 65535, "table capacity")
        stats["E"]["groups"] += total
        stats["F"]["groups"] += count
        lists.append(dict(list=index, frame=frame, canonical=len(rows), tiny=len(tiny),
                          bulk=bulk, packed_groups=count))
    require(tail is not None, "no observable omitted tail")
    return stats, lists, tail


def geometry(groups, parent):
    stats, lists, tail = vector_plan(groups)
    plans = {a: parent["plans"][a] for a in "BD"}
    require(sum(r["bulk"] for r in lists) == 14868 and
            sum(r["tiny"] for r in lists) == 9712, "wrong tier partition")
    for arm in "EF":
        p = dict(plans["B"])
        if arm == "F":
            p["dispatches"] = 32
        for field in ("groups", "vectors", "unaligned_vectors", "scalar_words", "tails", "vacant_tiles"):
            p[field] = stats[arm][field]
        require(16 * p["vectors"] + 4 * p["scalar_words"] == p["shader_bytes"] == 223253592 and
                p["entries"] == 24580 and p["unaligned_vectors"] <= p["vectors"], "payload mismatch")
        plans[arm] = p
    manifest = [f"heap_tiles=1 seed={base.SEED} sha256={base.ARCHIVE} stored_blake3={base.INPUT} "
                f"selected=32 guarded_bytes={WIDTH}"]
    for arm in "BD":
        manifest.append(f"plan={arm} {fields(plans[arm])}")
    manifest.extend(fields(r) for r in lists)
    for arm in "EF":
        manifest.append(f"plan={arm} {fields(plans[arm])}")
    manifest.append(f"cpu=pass final_sha256={parent['image']}")
    return dict(manifest=manifest, selected=lists, plans=plans, negative_tail=tail,
                negative_word=parent["negative_word"], image=parent["image"],
                allocated=parent["allocated"], totals=parent["totals"])


def parse(rows, ref, mode, control=None, pins=None):
    pins = pins or {}
    prefix = ref["manifest"]
    require(mode in ("gpu", "time"), "device mode")
    require(len(rows) == len(prefix) + 12 + (20 if mode == "time" else 0) and
            rows[:len(prefix)] == prefix, "CPU prefix or device record count")
    stream = iter(rows[len(prefix):])
    scalar, = match(next(stream), "scatter_sha256=" + DIGEST, "scalar shader")
    adapter = (f"vendor={UINT} device={UINT} luid_high={INT} luid_low={UINT} gpu_hz={UINT} "
               f"qpc_hz={UINT} upload={UINT} default={UINT} readback={UINT}")
    vendor, device, high, low, hz, qpf, upload, default, readback = map(
        int, match(next(stream), adapter, "adapter"))
    require((vendor, device, hz, qpf) == base.HARDWARE and -(1 << 31) <= high < (1 << 31)
            and low <= base.U32 and bool(high or low), "adapter or counter frequency")
    require(dict(upload=upload, default=default, readback=readback) == ref["allocated"], "memory footprint")
    if control is not None:
        require(control["shader"] == scalar and control["luid"] == [high, low] and
                control["gpu_hz"] == hz and control["qpc_hz"] == qpf, "original scalar, instance or clocks")
    e, = match(next(stream), "kernel=E sha256=" + DIGEST, "E kernel")
    root, = match(next(stream), "packed_root_sha256=" + DIGEST, "F root")
    f, = match(next(stream), "kernel=F sha256=" + DIGEST, "F kernel")
    identities = {"scalar": scalar, "e": e, "f": f, "root": root}
    require(len(set(identities.values())) == 4 and "0" * 64 not in identities.values(), "duplicated or null code")
    require(all(k in identities and identities[k] == v.lower() for k, v in pins.items()), "kernel pin")
    require(next(stream) == f"negative=pass omitted_dword={ref['negative_word']} changed=1", "sparse mutation")
    require(next(stream) == f"negative_tail=pass {fields(ref['negative_tail'])}", "partial vector mutation")
    for arm in ARMS:
        require(next(stream) == f"verified={arm} lists=32 bytes={33 * WIDTH} final_sha256={ref['image']}",
                "guarded prefixes, arm order or final hash")
    samples = []
    if mode == "time":
        for number, order in enumerate((ARMS, *ORDERS), -1):
            for slot, arm in enumerate(order):
                layout = (f"round={number} slot={slot} arm={arm} record_qpc={UINT} "
                          f"submit_wait_qpc={UINT} gpu_ticks={UINT} checked={WIDTH}")
                rec, wait, gpu = map(int, match(next(stream), layout, "timing"))
                require(min(rec, wait, gpu) >= 100 and rec + wait < 30 * qpf and gpu <= 30 * hz,
                        "timer range or resolution")
                require((gpu - 2) * qpf <= (wait + 2) * hz, "GPU outside host enclosure")
                us = dict(record=1e6 * rec / qpf, submit_wait=1e6 * wait / qpf,
                          serialized=1e6 * (rec + wait) / qpf, gpu=1e6 * gpu / hz)
                samples.append(dict(round=number, order=order, slot=slot, arm=arm,
                                    record_qpc=rec, submit_wait_qpc=wait, gpu_ticks=gpu, sweep_us=us))
    require(next(stream) == f"complete=1 timed={16 if mode == 'time' else 0}", "completion")
    return dict(vendor=vendor, device=device, luid=[high, low], gpu_hz=hz, qpc_hz=qpf,
                identities=identities, supplied_pins=pins, original_instance_checked=control is not None,
                warmup=samples[:4], measured=samples[4:])


def summary(records):
    require([(r["round"], r["slot"], r["arm"]) for r in records] ==
            [(i, j, a) for i, order in enumerate(ORDERS) for j, a in enumerate(order)], "balance")
    result = {}
    for key in ("record", "submit_wait", "serialized", "gpu"):
        timing = {a: [r for r in records if r["arm"] == a] for a in ARMS}
        samples = {a: [r["sweep_us"][key] for r in t] for a, t in timing.items()}
        eps = 2e6 / base.HARDWARE[2 if key == "gpu" else 3]
        pairs = {}
        for c, v in combinations(ARMS, 2):
            pairs_us = list(zip(samples[v], samples[c], strict=True))
            delta = [x - y for x, y in pairs_us]
            pct = [100 * (x / y - 1) for x, y in pairs_us]
            leave_out = [median(pct[:j] + pct[j+1:]) for j in range(4)]
            sensitivity = [median(100 * ((x + sign * eps) / (y - sign * eps) - 1)
                                  for x, y in pairs_us) for sign in (-1, 1)]
            slots = [{r["slot"]: r["sweep_us"][key] for r in timing[a]} for a in (v, c)]
            matched = [100 * (slots[0][i] / slots[1][i] - 1) for i in range(4)]
            pairs[f"{v}_vs_{c}"] = dict(
                delta_us=delta, range_us=base.interval(delta), delta_pct=pct, range_pct=base.interval(pct),
                lower=sum(d < 0 for d in delta), ties=delta.count(0),
                leave_one_round_out_median_pct=base.interval(leave_out),
                median_pct_two_tick_sensitivity=sensitivity,
                variant_before_control=[x["slot"] < y["slot"] for x, y in zip(timing[v], timing[c], strict=True)],
                matched_slot_cross_round_pct=matched)
        result[key] = dict(sweep_us={a: base.interval(values) for a, values in samples.items()}, paired=pairs)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path, nargs="?")
    parser.add_argument("--mode", choices=("cpu", "gpu", "time"), required=True)
    parser.add_argument("--trace", type=Path, required=True)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--integrated-object", type=Path, help="Exact runtime CSO for the warning-free F replay")
    parser.add_argument("--cpu", type=Path, required=True)
    parser.add_argument("--sha256")
    parser.add_argument("--control", type=Path)
    parser.add_argument("--control-sha256")
    for name in ("scalar", "e", "f", "root"):
        parser.add_argument(f"--{name}-sha256")
    args = parser.parse_args()
    try:
        pins = {k: v for k in ("scalar", "e", "f", "root") if (v := getattr(args, k + "_sha256")) is not None}
        require((args.log is None and args.sha256 is None and not pins and args.control is None) if args.mode == "cpu"
                else args.log is not None and args.sha256, "receipt arguments")
        require((args.control is None) == (args.control_sha256 is None), "control needs both log and pin")
        integrated = args.integrated_object is not None
        exe = INTEGRATED_EXE if integrated else EXE
        codes = CODE
        if integrated:
            require(args.mode != "cpu" and args.control is not None, "integrated device replay needs the original control")
            base.read(args.integrated_object, INTEGRATED_SHADER, 1 << 20)
            codes = {**CODE, "f": INTEGRATED_SHADER}
        base.read(args.exe, exe, 4 << 20)
        cpu = base.lines(base.read(args.cpu, CPU, 32768))
        groups = base.selected(base.read(args.trace, base.ARCHIVE, 1374336))
        image = base.image_digest(groups, base.SEED)
        require(image == base.IMAGE, "independent full guarded reference")
        parent = base.geometry(groups, base.SEED, image)
        ref = geometry(groups, parent)
        require(cpu == ref["manifest"], "independent CPU geometry or image")
        report = dict(score=False, mode=args.mode, seed=base.SEED, exe_sha256=exe, cpu_sha256=CPU,
                      trace_sha256=base.ARCHIVE, input_blake3=base.INPUT, canonical_blake3=base.CANONICAL,
                      reference={k: v for k, v in ref.items() if k != "manifest"},
                      scope=[
                          "Excluded diagnostic geometry. Payloads synthetic. No title execution or parity inference.",
                          "Each observation is 32 complete DIRECT lists. GPU overlaps host submission and waiting.",
                          "Four paired rounds. Descriptive ranges and sensitivities only. Slot comparisons cross rounds.",
                          "Pins check files and reported identities. Verify process provenance and exit status separately.",
                      ])
        if args.mode != "cpu":
            control = None
            if args.control is not None:
                data = base.read(args.control, args.control_sha256, 65536)
                control = base.parse(base.lines(data), parent, "time")
                report["control_sha256"] = sha256(data).hexdigest()
            data = base.read(args.log, args.sha256, 65536)
            report["log_sha256"] = sha256(data).hexdigest()
            require(all(codes[k] == v.lower() for k, v in pins.items()), "changed archived shader pins")
            rows = base.lines(data) if integrated else device_lines(data, len(cpu))
            report["device"] = parse(rows, ref, args.mode, control, codes)
            if integrated:
                report["integrated_object_sha256"] = INTEGRATED_SHADER
            report["compiler_diagnostic"] = None if integrated else dict(
                sha256=DIAGNOSTIC, bytes=398, trailing_nul=True,
                warnings=["X4000 read_one(14,49)", "X4000 read_four(22,50)", "X4000 read_one(14,49)"],
                scope="FXC reported potentially uninitialized variables in F. Preserve for review before using the kernel.")
            if args.mode == "time":
                report["summary"] = summary(report["device"]["measured"])
        print(json.dumps(report, indent=2, allow_nan=False))
    except (ValueError, OSError, ImportError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
