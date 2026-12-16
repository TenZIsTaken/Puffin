"""Scalar scanline oracle and strict receipts for sparse grouped mesh publication."""
import argparse
from fractions import Fraction
from hashlib import sha256
import json
from pathlib import Path
import struct
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import report as original
from report import require

SIZES = (96, 384, 1536)
CENTERS = ((128, 128), (136, 32), (146, 32), (152, 44))
HITS = ((0, 0, 1, 2), (0, 0, 0, 3), (0, 0, 0, 5), (0, 0, 0, 1))


def inside(triangle, point):
    """A horizontal line crossing the open interiors of the two edges."""
    if len(set(triangle)) < 3:
        return False
    x, y = point
    crossings = []
    for (a, b), (c, d) in zip(triangle, triangle[1:] + triangle[:1], strict=True):
        require(b != y, "sample tied with a vertex row")
        if min(b, d) < y < max(b, d):
            hit = Fraction(a) + Fraction((y - b) * (c - a), d - b)
            require(hit != x, "sample on edge")
            crossings.append(hit)
    require(len(crossings) in (0, 2), "malformed triangle")
    return len(crossings) == 2 and min(crossings) < x < max(crossings)


def coverage(data):
    require(len(data) == 1286024 and sha256(data).hexdigest() == original.PACK, "input pack")
    require(data[:8] == b"MSGRID01", "archive type")
    cursor = 8

    def words(count):
        nonlocal cursor
        values = struct.unpack_from(f"<{count}I", data, cursor)
        cursor += 4 * count
        return values

    answer = []
    for case in range(8):
        bias = case % 4
        require(words(2) == (case // 4, bias * 4), "case identity")
        root = words(8)
        require(root == (bias*32, bias*256, bias*512, 1 + ((case//4) << 28),
                         0, 0, bias << 30, 2), "b0 source")
        counts = [words(2) for _ in range(4)]
        resources = []
        for _ in range(13):
            _, count = words(2)
            resources.append(words(count))
        geom, vertices = resources[2], resources[11]
        require(geom[bias:bias+2] == (4, 768) and resources[1][:16:4] == (0, 1, 2, 3), "selectors")
        first = bias + 19
        hits = []
        for g, (vertex_count, primitive_count) in enumerate(counts):
            header, index = geom[bias+3+4*g:bias+5+4*g]
            require((header & 127) + 1 == vertex_count and 1 + ((header >> 7) & 127) ==
                    primitive_count == original.SOURCE[bias][g], "group counts")
            points = []
            for i in range(vertex_count):
                n = (geom[first+768+i//2] >> (16*(i % 2))) & 65535
                require(n < vertex_count, "vertex range")
                points.append((16 + (vertices[65+3*n] >> 16), 240 - (vertices[64+3*n] & 255)))
            covered = centered = 0
            for i in range(primitive_count):
                word = geom[first + (index >> 16) + i]
                tri = [points[(word >> s) & 127] for s in (0, 7, 14)]
                covered += inside(tri, CENTERS[bias])
                centered += inside(tri, (128, 128))
            require(centered == (primitive_count if vertex_count >= 3 else 0), "seed or terminal")
            hits.append(covered)
        require(tuple(hits) == HITS[bias] and 0 < sum(hits) < 4 * hits[-1], "sparse coverage")
        if case < 4:
            answer.append(tuple(hits))
        else:
            require(answer[bias] == tuple(hits), "typed identity")
    require(cursor == len(data), "trailing bytes")
    return tuple(answer)


def plans(hits, packets):
    require(packets in SIZES, "packet scale")
    jobs = []
    for kind, cycle in enumerate(original.CYCLES):
        path = [x for k, m in cycle for x in original.states(k, m)] * (packets // len(cycle))
        for bias, row in enumerate(hits):
            active = sum(4 * row[-1] if kind and typed else sum(row) for typed in path)
            seed = original.work(bias, False, [0])[1]
            primitives, _ = original.work(bias, kind, path)
            terminal, terminal_active = original.work(bias, kind, path[-1:])
            require(0 < active < 2**24 and terminal_active <= 512, "count precision")
            changes = sum(x != prev for x, prev in zip(path, [0]+path[:-1], strict=True))
            jobs.append(dict(job=len(jobs), stream=original.PROFILES[kind], bias=bias, packets=packets,
                             rows=len(path), changes=changes, seed=seed, active=active,
                             terminal=terminal_active, primitives=primitives+terminal))
    return jobs


def cpu(receipt, hits, jobs):
    digest = sha256()
    item = 0
    for bias in range(4):
        for kind, cycle in enumerate(original.CYCLES):
            for length, mask in cycle:
                rows = original.states(length, mask)
                triangles, active = original.work(bias, kind, rows)
                prefix = (f"grid={item} rows={length} mask={mask} remap={int(kind != 0)} "
                          f"triangles={triangles} nondegenerate={active} ")
                digest.update("".join(receipt.take(prefix, original.HASHES)).encode("ascii"))
                item += 1
    require(digest.hexdigest() == original.TRIPLES, "admitted full raster and source records")
    receipt.take(f"pack={original.PACK} original={original.ORIGINAL} grouped={original.BATCH} pixel={original.COUNT}")
    for i, (x, y) in enumerate(CENTERS):
        receipt.take(f"sparse={i} x={x} y={y} hits=" + ",".join(map(str, hits[i])))
    for job in jobs:
        receipt.take(original.fields(job))
    receipt.take("cpu=pass jobs=12 gather_patterns=256 rejected=20 traces=72")


def costs(job, arm):
    p, rows = job["packets"], job["rows"]
    calls, words, sets, switches, gathered = rows, 8*rows, rows, 0, 0
    if arm == "cached":
        sets = job["changes"]
        words = 8*sets
    elif arm == "wide":
        words, sets, switches = words + 32, rows + 2, 2
    elif arm in ("group", "burst"):
        entries = 1 if arm == "group" else p
        calls, words, sets, switches, gathered = p, 32*p + 8*entries, p+entries, 2*entries, 32*p
    return dict(calls=calls+1, setters=sets, words=words, switches=switches,
                gathered=gathered, groups=4*(rows+1))


def prefix(phase, sweep, job, slot, arm):
    row = f"phase={phase} sweep={sweep} job={job['job']} slot={slot} arm={arm} " + original.fields(costs(job, arm))
    if phase == "measure":
        return row + " "
    return (row + f" ms={512*(job['rows']+1)} primitives={job['primitives']} "
            f"ps={job['active'] + job['terminal']} image=exact")


def device(receipt, jobs, measure, detail):
    receipt.take(f"adapter={original.ADAPTER}")
    receipt.take(f"device=ready gpu_hz={original.GPU_HZ} qpc_hz={original.QPC_HZ} sweeps={12 if measure else 0}")
    observed = []
    schedule = [[] for _ in jobs]
    cpu_last = gpu_last = 0
    for phase, sweep, ids in original.schedule(measure):
        for i in ids:
            arms = original.order(sweep, i)
            if phase == "measure":
                schedule[i].append(arms)
            for slot, arm in enumerate(arms):
                row = prefix(phase, sweep, jobs[i], slot, arm)
                if phase != "measure":
                    receipt.take(row)
                    continue
                q0, q1, t0, t1 = map(int, receipt.take(row, original.CLOCK))
                require(cpu_last <= q0 < q1 < 2**63 and q1-q0 < original.QPC_HZ and
                        gpu_last <= t0 < t1 < 2**64 and t1-t0 < original.GPU_HZ, f"clock row {receipt.pos}")
                cpu_last, gpu_last = q1, t1
                observed.append(dict(sweep=sweep, job=i, arm=arm, slot=slot, q0=q0, q1=q1, t0=t0, t1=t1,
                                     cpu=q1-q0, gpu=t1-t0))
    receipt.take("pass mode=measure verified=144 timed=864 pixels=8064 fences=169" if measure else
                 "pass mode=gpu verified=144 timed=0 pixels=1152 fences=25")
    results = dict(adapter=original.ADAPTER, gpu_hz=original.GPU_HZ, qpc_hz=original.QPC_HZ,
                   verified=144, timed=len(observed))
    if measure:
        for orders in schedule:
            original.balance(orders[:6])
            original.balance(orders[6:])
        for stream in original.PROFILES:
            subset = [s for s in observed if jobs[s["job"]]["stream"] == stream]
            plans_for_stream = [job for job in jobs if job["stream"] == stream]
            first = plans_for_stream[0]
            results[stream] = dict(
                rows_per_bias=first["rows"], per_bias={arm: costs(first, arm) for arm in original.ARMS},
                individual=[original.by_bias(subset, job) for job in plans_for_stream],
                cpu=original.summarize(subset, "cpu", original.QPC_HZ),
                gpu=original.summarize(subset, "gpu", original.GPU_HZ))
        if detail:
            results["observations"] = observed
    return results


def analyze(data, archive, mode, packets, detail=False):
    require(mode in ("cpu", "gpu", "measure") and len(data) <= 512*1024, "mode or length")
    receipt = original.Receipt(data.decode("utf-8-sig"))
    hits = coverage(archive)
    jobs = plans(hits, packets)
    cpu(receipt, hits, jobs)
    result = dict(mode=mode, score=False, scope="sparse grouped mesh synthetic workload",
                  digest=sha256(data).hexdigest(), pack=original.PACK, original=original.ORIGINAL,
                  grouped=original.BATCH, pixel=original.COUNT, packets=packets, centers=CENTERS, hits=hits)
    if mode == "cpu":
        receipt.take("pass mode=cpu")
    else:
        result.update(device(receipt, jobs, mode == "measure", detail))
    require(receipt.pos == len(receipt.rows), "trailing rows")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--mode", choices=("cpu", "gpu", "measure"), default="measure")
    parser.add_argument("--packets", type=int, choices=SIZES, default=384)
    parser.add_argument("--detail", action="store_true")
    args = parser.parse_args()
    try:
        with args.log.open("rb") as f:
            data = f.read(512*1024 + 1)
        with args.archive.open("rb") as f:
            archive = f.read(1286025)
        result = analyze(data, archive, args.mode, args.packets, args.detail)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
