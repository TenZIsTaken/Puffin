"""Audit every diagnostic observation, including rejected runs. Never score."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from verify import CENTERS, coverage, cpu, plans, prefix, original, require

NAMES = ("center", "fraction", "crop", "wider", "taller", "margin", "integral", "full")
FIELDS = re.compile(r"ms=([0-9]+) primitives=([0-9]+) ps=([0-9]+) ps_expected=([0-9]+) "
                    r"observed=([0-9]+) expected=([0-9]+) actual_bits=([0-9,]+) "
                    r"expected_bits=([0-9,]+) match=([01])")


def coordinates(mode, bias):
    x, y = (128, 128) if mode == "center" else CENTERS[bias]
    scale = {"margin": 16, "full": 256}.get(mode, 1)
    w = (5, 16, 64, 16)[bias] if mode in ("wider", "integral") else scale
    h = (5, 12, 12, 32)[bias] if mode in ("taller", "integral") else scale
    left, top = 640 - w*x, 128 - h*y
    if mode == "integral":
        require(left % 256 == top % 256 == 0, "fractional origin")
    if mode in ("margin", "integral", "full"):
        require(left <= 512 and left + w*256 >= 768 and top <= 0 and top + h*256 >= 256,
                "expected full cell")
    scissor = "full" if mode in ("center", "fraction") else "body"
    return (f"viewport={mode} bias={bias} x256={left} y256={top} width={w} "
            f"height={h} scissor={scissor}")


def bits(integer):
    return struct.unpack("<I", struct.pack("<f", integer))[0]


def reference(mode, job):
    count = job["active"]
    if mode == "center":
        shape = job["job"] // 4
        cycle = original.CYCLES[shape]
        rows = [flag for k, mask in cycle for flag in original.states(k, mask)]
        count = original.work(job["bias"], shape, rows)[1] * (384 // len(cycle))
    return (bits(job["seed"]), 0, bits(count), 0, bits(job["terminal"]), 0, 0, 0), count


def observe(receipt, mode, job, slot, arm):
    pre = prefix("measure", 0, job, slot, arm).replace("phase=measure", "phase=probe")
    tokens = receipt.take(pre + f"probe={mode} ", FIELDS)
    ms, primitives, ps, claimed_ps, observed, claimed_count = map(int, tokens[:6])
    readback, claimed_image = [tuple(map(int, p.split(","))) for p in tokens[6:8]]
    target, count = reference(mode, job)
    require(len(readback) == 8 and all(0 <= x < 2**32 for x in readback) and 0 <= observed <= 2**24 and
            readback[2] == bits(observed), f"malformed readback at row {receipt.pos}")
    expected_ps = count + job["terminal"]
    require(claimed_image == target and claimed_count == count and claimed_ps == expected_ps,
            f"incorrect CPU claim at row {receipt.pos}")
    work = ms == 512*(job["rows"]+1) and primitives == job["primitives"]
    rest = readback[:2] + readback[3:] == target[:2] + target[3:]
    match = work and rest and observed == count and ps == expected_ps
    require(match == bool(int(tokens[8])), f"misclassified observation at row {receipt.pos}")
    return dict(arm=arm, slot=slot, matched=match, mesh=work, guards_and_restore=rest, ms=ms,
                primitives=primitives, ps=ps, expected_ps=expected_ps, body=observed, expected=count,
                body_ps=ps-job["terminal"], pixels=readback)


def analyze(data, archive, status, detail=False):
    receipt = original.Receipt(data.decode("utf-8-sig"))
    hits = coverage(archive)
    jobs = plans(hits, 384)
    cpu(receipt, hits, jobs)
    for mode in NAMES:
        for bias in range(4):
            receipt.take(coordinates(mode, bias))
    result = dict(score=False, diagnostic_only=True, log_sha256=sha256(data).hexdigest())
    if status is None:
        receipt.take("pass mode=cpu")
        require(receipt.pos == len(receipt.rows), "unexpected device data")
        return result
    receipt.take(f"adapter={original.ADAPTER}")
    rejected = 0
    for mode in NAMES:
        cases = []
        for i, job in enumerate(jobs):
            observations = [observe(receipt, mode, job, slot, arm)
                            for slot, arm in enumerate(original.order(0, i))]
            bad = sum(not row["matched"] for row in observations)
            item = dict(job=i, rejected=bad, observed=sorted({row["body"] for row in observations}),
                        body_ps=sorted({row["body_ps"] for row in observations}),
                        expected=observations[0]["expected"],
                        all_mesh=all(row["mesh"] for row in observations),
                        all_guards_and_restore=all(row["guards_and_restore"] for row in observations))
            if detail:
                item["arms"] = observations
            cases.append(item)
        count = sum(c["rejected"] for c in cases)
        receipt.take(f"variant={mode} rejected={count}")
        result[mode] = dict(rejected=count, jobs=cases)
        rejected += count
    receipt.take(f"diagnostic=complete samples=576 rejected={rejected} fences=97 timed=0")
    require(status == (3 if rejected else 0), "exit did not reflect diagnostic result")
    require(receipt.pos == len(receipt.rows), "trailing diagnostic data")
    result.update(rejected=rejected, exit_code=status, timed=0, samples=576)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--detail", action="store_true")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--cpu", action="store_true")
    mode.add_argument("--status", choices=(0, 3), type=int)
    args = parser.parse_args()
    try:
        with args.log.open("rb") as f:
            data = f.read(512*1024+1)
        require(len(data) <= 512*1024, "oversized receipt")
        with args.archive.open("rb") as f:
            archive = f.read(1286025)
        result = analyze(data, archive, args.status, args.detail)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(result, allow_nan=False, indent=2))


if __name__ == "__main__":
    main()
