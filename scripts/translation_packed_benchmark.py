"""Verify packed_cursor synthetic offscreen receipts and retain every paired interval.

Pass LOG --mode cpu|verify|measure --cpu-sha256 HEX. HEX pins the bytes of
a separate --cpu log, including its line endings. The --gpu or --time run
must repeat that exact prefix. Supply --shaders DIR if the six msXY.dxil
files are outside LOG's directory. GPU and QPC clocks default to the
previously verified mesh_bind device. This script never invokes a device.
"""
import argparse
from collections import Counter
from dataclasses import dataclass
from functools import cache
from hashlib import sha256
import json
from pathlib import Path
from statistics import median
from struct import pack, unpack_from
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_mask_timing import (SHA, describe, digest, fields, lines, paired,
                                     read, require, ticks)


TAG = "packed_cursor=1 baseline=A cursor=B unroll=C"
NAMES = tuple(f"ms{trace}{arm}" for trace in range(2) for arm in range(3))
# Exact historical fixed singles compiled from mesh_bind/records.hlsl.
FIXED = {
    "ms00": "8823bbad7b1509c3b37be6b741e27040e95c64cc96f5ec29d1e99590329a5c58",
    "ms10": "71217b8715b97626b75edbe4f83c5475f70ebfc64a9ff2bd154a68338b95c47f",
}
VIEWS = 3843, 3843, 2048 * 228
MASK = 0xffffffff
SENTINEL = 0xbad0cafe
TAIL = pack("<I", SENTINEL)
GUARD = TAIL * 4
LANES, GROUPS, BATCH = 128, 48, 4
CPU_LINES = 1 + len(NAMES) + 3 + 83 + 1
VERIFY_LINES = CPU_LINES + 2 + 83 + 1
ORDERS = ("ABC", "CBA", "BCA", "ACB", "CAB", "BAC")
DOMAINS = "eight", "divergent"
# Keep the original mesh_bind directions and also calculate fixed/native
# and cursor/native directly. Median ratios need not invert exactly.
PAIRS = "BA", "CA", "CB", "AC", "BC"
GPU_HZ, QPC_HZ = 1_000_000_000, 10_000_000


def inputs():
    """Rebuild the three allocations, including poison before and after each view."""
    images = []
    for k, words in enumerate(VIEWS):
        data = bytearray(pack("<I", 0xdecafbad) * (words + 12))
        for i in range(words + 4):
            x = ((k + 1) * 0x41c64e6d + i) & MASK
            x = ((x ^ (x >> 16)) * 0x7feb352d) & MASK
            x = ((x ^ (x >> 15)) * 0x846ca68b) & MASK
            data[16 + 4*i:20 + 4*i] = pack("<I", x ^ (x >> 16))
        images.append(data)
    images[0][16:40] = pack("<6I", 0, MASK, 0x80000000, 0x7fc00001, 0xff800000, 1)
    for row in range(128):
        begin = 16 + row * 912
        images[2][begin:begin+912] = bytes((row * 73 + j * 151) & 255 for j in range(912))
    return images


@dataclass
class Case:
    mode: int
    shifts: int
    origin: int
    stride: int = 1
    mask: int = 2047
    sources: tuple = (0,1,2)
    starts: tuple = (4,4,4)
    sizes: tuple = VIEWS
    groups: int = 1


def job(n):
    require(0 <= n < 83, "unexpected case")
    if n < 64:
        return Case(n % 2, n, 19 * n)
    if n < 75:
        case = Case(2, 57, 0)
        if n == 65:
            case.sources = (1,0,2)
        if 66 <= n <= 68:
            case.shifts ^= 4 ** (n - 66)
        if n == 69:
            case.starts = (4,4,8)
        if n == 70:
            case.sizes = (3828,3833,915)
        if 71 <= n <= 73:
            case.sizes = tuple(size if k != n-71 else 0 for k,size in enumerate(VIEWS))
        if n == 74:
            case.origin, case.mask, case.stride = 65535,65535,0
        return case
    i = n - 75
    return Case(i//4, (57 + 17*i) % 64, 256 + 79*i, 37 if i>=4 else 1,
                starts=tuple(8 if i & (1 << k) else 4 for k in range(3)), groups=GROUPS)


def record_table(image, bias, brief):
    """For every possible index, construct a full trace row and the
    equivalent rolling-sum contribution. Descriptor bounds apply to
    each DWORD, including partially present vectors and null inputs.
    """
    table = []
    for identifier in range(256):
        start = 60*identifier + 4*bias
        available = max(0, min(15, (len(image)-start)//4))
        fields = unpack_from("<15I", bytes(image[start:start+60]).ljust(60,b"\x00"))
        flags = fields[14]
        used = {1:14}
        if brief:
            if not flags & 2:
                used.update(enumerate((*range(10),13),2))
        else:
            used.update(enumerate(range(3),2))
            for bit, first in ((1,5),(2,12)):
                if flags & bit:
                    used.update(enumerate((3,4,5,6,11,12),first))
                    if flags & (4*bit):
                        used[first+6] = 7
        live = {0:identifier, **{slot:fields[f] for slot,f in used.items()}}
        score = sum((9+2*i)*x for i,x in live.items()) & MASK
        trace = pack("<20I", *(live.get(i,SENTINEL) for i in range(20)))
        table.append((score,trace,sum(1 << slot for slot in live),
                      sum(f >= available for f in used.values())))
    return table


def predict(n, images, coverage):
    case = job(n)
    views = []
    for k,start,words in zip(case.sources,case.starts,case.sizes):
        require(start % 4 == 0 and 4*(start+words) <= len(images[k]), "bad predicted descriptor")
        views.append(memoryview(images[k])[4*start:4*(start+words)])
    trace = case.mode == 2
    sources = (1,1,0,0)
    tables = [record_table(views[v], (case.shifts >> (v*2)) & 3, k%2)
              for k,v in enumerate(sources)]
    row_bytes = 256*80 if trace else 4
    blank = TAIL * (row_bytes//4)
    h = sha256(GUARD)
    loop_hash = [sha256() for _ in range(4)]
    skipped = visits = refills = watchdog = partial = oob = field_oob = 0
    for lane in range(case.groups * LANES):
        if case.mode and lane%8 == 7:
            skipped += 1
            h.update(blank*4)
            continue
        origin = ((case.origin + lane * case.stride) & case.mask) * 912
        for k,offset in enumerate((24,4,64,44)):
            if trace:
                count = lane-63 if 64 <= lane < 96 else 256
            else:
                count = (lane*7 + k*13)%32 + 1 if case.mode else 8
            visits += count
            refills += (count+3)//4
            watchdog += count == 256
            if count % 4:
                partial |= 1 << (count%4)
            first = origin + offset + (case.shifts//16)*4
            require(first % 4 == 0 and first+count <= 0x7fffffc0, "unexpected clamp domain")
            buf = bytes(views[2][first:first+count])
            oob += count-len(buf)
            ids = buf.ljust(count,b"\x00")
            table = tables[k]
            if trace:
                events = [table[i] for i in ids]
                output = b"".join(e[1] for e in events) + blank[count*80:]
                loop_hash[k].update(output)
                for _,_,used,missing in events:
                    coverage[k][256] |= used
                    field_oob += missing
                if lane < 64:
                    for at,identifier in enumerate(buf):
                        coverage[k][identifier] |= 1 << (at%4)
            else:
                score = 0x134df00d ^ (lane + k*91)
                for identifier in ids:
                    score = (score*16777619 + table[identifier][0]) & MASK
                output = pack("<I",score)
            h.update(output)
    h.update(GUARD)
    return dict(case=n, words=8+4*case.groups*LANES*(row_bytes//4), sha256=h.hexdigest(),
                groups=case.groups, skipped_lanes=skipped, trips=visits, packed_words=refills,
                watchdog=watchdog, partial_mask=partial, oob_index_bytes=oob,
                trace_oob_record_dwords=field_oob if trace else None,
                shifts=case.shifts, loop_pins=[item.digest() for item in loop_hash])


@cache
def oracle():
    images = inputs()
    coverage = [[0]*257 for _ in range(4)]
    cases = [predict(n,images,coverage) for n in range(83)]
    for k,seen in enumerate(coverage):
        require(seen[:256] == [15]*256 and seen[256] == (0x1fff if k%2 else 0x7ffff),
                "missing trace field or byte position")
    require({c["shifts"] for c in cases[:64]}==set(range(64))
            and any(c["watchdog"] for c in cases) and any(c["skipped_lanes"] for c in cases)
            and cases[70]["oob_index_bytes"] and cases[70]["trace_oob_record_dwords"]
            and cases[64]["partial_mask"] == 14, "missing tails, bias, watchdog or truncation coverage")
    pins = [c.pop("loop_pins") for c in cases]
    for n,expected in enumerate((15,12,3,15,15,15,12,3,15,15),65):
        changed = sum(1<<k for k in range(4) if pins[n][k] != pins[64][k])
        require(changed == expected, f"wrong mutation dependency at {n}")
        cases[n]["changed_loop_mask"] = changed
    require(len({c["sha256"] for c in cases})==82 and cases[73]["sha256"]==cases[74]["sha256"],
            "null and OOB or oracle collision")
    return [digest(b) for b in images], cases


def oracle_rows():
    buffers,cases = oracle()
    return [*(f"input={i} sha256={h}" for i,h in enumerate(buffers)),
            *(f"oracle={c['case']} words={c['words']} sha256={c['sha256']}" for c in cases),
            "coverage=all cases=83 traces=11 shifts=64"]


def shader_pins(folder):
    """Bind embedded program receipts to the actual, separately audited blobs."""
    pins = {}
    for name in NAMES:
        with (folder / (name+".dxil")).open("rb") as f:
            blob = f.read(1024*1024 + 1)
        require(32 <= len(blob) <= 1024*1024 and blob[:4]==b"DXBC"
                and unpack_from("<II",blob,20)==(1,len(blob)), "invalid DXIL envelope")
        pins[name] = digest(blob)
    return pins


def manifest(rows,shaders):
    require(len(rows)==CPU_LINES and rows[0]==TAG, "wrong workload or CPU length")
    require(set(shaders)==set(NAMES) and len(set(shaders.values()))==len(NAMES), "shader set")
    for name,row in zip(NAMES,rows[1:]):
        actual = fields(row,"shader sha256")
        value = actual["sha256"]
        require(actual["shader"]==name and SHA.fullmatch(value) and value==shaders[name]
                and FIXED.get(name,value)==value, f"wrong shader for {name}")
    expected = oracle_rows()
    for i,(r,e) in enumerate(zip(rows[1+len(NAMES):],expected,strict=True)):
        require(r==e, f"independent workload mismatch at {e.split()[0]} (oracle row {i})")
    buffers,cases = oracle()
    return dict(input_sha256=buffers,shaders=shaders,cases=[c.copy() for c in cases])


def check_device(rows,cases,gpu_hz,qpc_hz):
    require(type(gpu_hz) is int and 0 < gpu_hz <= 100_000_000_000 and
            type(qpc_hz) is int and 0 < qpc_hz < (1 << 63), "invalid expected frequency")
    require(rows[0]==f"adapter=10de:2c05 wave=32 gpu_hz={gpu_hz}" and
            rows[1]==f"qpc_hz={qpc_hz} controls=matched", "wrong adapter, wave, controls or clocks")
    total = 0
    for n,c in enumerate(cases):
        words = c["words"]*3
        total += words
        expected = (f"checked={n} order={ORDERS[n%6]} fence={n+2} "
                    f"invocations={c['groups']*LANES} primitives={c['groups']} "
                    f"verified_words={words} sha256={c['sha256']}")
        require(rows[n+2]==expected, f"missing or incorrect GPU preflight at case {n}")
    require(rows[-1]==f"preflight_words={total} complete=1", "incomplete GPU preflight")
    return dict(adapter="10de:2c05",wave=32,gpu_hz=gpu_hz,qpc_hz=qpc_hz,preflight_words=total,
                last_fence=1+len(cases))


def timing(rows,cases,gpu_hz):
    """Each list has three separately bounded intervals. Compare only within a list."""
    previous = total = 0
    samples = []
    for seq,row in enumerate(rows[:-1]):
        block,position = divmod(seq,4)
        d = (position//2) ^ (block%2)
        null = bool((position%2) ^ (block//6) ^ d)
        order = ORDERS[(block+3*d)%6]
        actual = "AAA" if null else order
        jobs = list(range(75+BATCH*d,75+BATCH*(d+1)))
        words = sum(cases[j]["words"] for j in jobs)*3
        total += words
        fence = len(cases)+2+seq
        expected = (f"domain={d} block={block} null={int(null)} order={order} arms={actual} "
                    f"fence={fence} verified_words={words} ticks=")
        require(row.startswith(expected), f"schedule, fence or extent at sample {seq}")
        stamps = ticks(row[len(expected):],6)
        elapsed = {}
        for p,label in enumerate(order):
            start,end = stamps[2*p:2*p+2]
            # A readback copy separates the arms. A timestamp shared
            # across both intervals cannot establish that dependency.
            require(previous < start < end, f"clock order or shared counter at sample {seq}, slot {p}")
            elapsed[label] = end-start
            previous = end
        samples.append(dict(sample=seq,block=block,domain=DOMAINS[d],null=null,order=order,
                            actual=actual,fence=fence,jobs=jobs,verified_words=words,
                            ticks=[str(t) for t in stamps],elapsed_ticks=elapsed,
                            gap_ticks=[stamps[2]-stamps[1],stamps[4]-stamps[3]],
                            us_per_dispatch={a:t*1e6/(BATCH*gpu_hz) for a,t in elapsed.items()}))
    draws = len(samples)*BATCH*3
    require(rows[-1]==f"timed_words={total} blocks=48 draws={draws} complete=1", "timed completion")
    return dict(timed_words=total,timed_dispatches=draws,last_fence=samples[-1]["fence"],
                samples=samples)


def summary(samples):
    require([s["block"] for s in samples]==list(range(12)) and
            Counter(s["order"] for s in samples)==Counter(ORDERS*2), "missing order or block")
    timings = {a:describe([s["us_per_dispatch"][a] for s in samples]) for a in "ABC"}
    physical = [median(s["us_per_dispatch"][s["order"][i]] for s in samples) for i in range(3)]
    comparisons = {}
    for p in PAIRS:
        data = paired(samples,*p)
        data["median_percent"] = (data["distribution"]["median"]-1)*100
        data["order_median_ratio"] = {k:median(v) for k,v in data["by_order"].items()}
        data["max_abs_percent"] = max(abs(r-1)*100 for r in data["ratios"])
        comparisons[p] = data
    return dict(label_us_per_dispatch=timings,position_medians_us=physical,
                minimum_interval_ticks=min(min(s["elapsed_ticks"].values()) for s in samples),
                position_skew=max(physical)/min(physical),paired=comparisons)


def domain(samples,cases):
    trials = [s for s in samples if not s["null"]]
    controls = [s for s in samples if s["null"]]
    real,aaa = summary(trials),summary(controls)
    require(aaa["position_skew"] <= 1.35, "all-A position skew exceeds mesh_bind guard")
    require(all((s["jobs"],s["order"])==(c["jobs"],c["order"]) and abs(s["sample"]-c["sample"])==1
                for s,c in zip(trials,controls)), "unpaired order control")
    control_first = [c["sample"]<s["sample"] for s,c in zip(trials,controls)]
    require(len({(s["order"],first) for s,first in zip(trials,control_first)})==12, "position bias")
    jobs = trials[0]["jobs"]
    work = dict(cases=jobs,ms_threads=BATCH*LANES*GROUPS,
                active_lanes=BATCH*LANES*GROUPS-sum(cases[j]["skipped_lanes"] for j in jobs),
                lane_index_reads_A=sum(cases[j]["trips"] for j in jobs),
                lane_index_reads_B_or_C=sum(cases[j]["packed_words"] for j in jobs))
    return dict(work_per_interval=work,trial=real,all_A_positions=aaa,control_first=control_first)


def audit(raw, *, mode, cpu_sha256, shaders, gpu_hz=GPU_HZ, qpc_hz=QPC_HZ):
    rows = lines(raw)
    require(len(rows)=={"cpu":CPU_LINES,"verify":VERIFY_LINES,"measure":VERIFY_LINES+49}.get(mode),
            "wrong mode or receipt length")
    prefix = b"".join(raw.splitlines(keepends=True)[:CPU_LINES])
    require(isinstance(cpu_sha256,str) and digest(prefix)==cpu_sha256.lower(), "pinned CPU receipt")
    info = manifest(rows[:CPU_LINES],shaders)
    info.update(mode=mode,cpu_sha256=digest(prefix),log_sha256=digest(raw),
                arms=dict(A="fixed singles",B="carried index",C="native four visits per index word"),
                score=False,scope=[
                    "Synthetic HLSL traversal only. No captured game inputs, translated mesh binaries or parity result.",
                    "The CPU oracle independently checks input bytes, trace rows and final summaries.",
                    "GPU word comparisons and statistics depend on the runner. Only expected digests are logged.",
                    "Compile structure and executable identity require separate artifact review.",
                ])
    if mode!="cpu":
        info.update(check_device(rows[CPU_LINES:VERIFY_LINES],info["cases"],gpu_hz,qpc_hz))
    if mode=="measure":
        info.update(timing(rows[VERIFY_LINES:],info["cases"],gpu_hz))
        info["domains"] = {d:domain([s for s in info["samples"] if s["domain"]==d],info["cases"])
                           for d in DOMAINS}
        info["scope"].extend([
            "Each GPU interval includes PSO and roots, four DispatchMesh calls and output transition.",
            "Index reads are source-level active-lane counts. Cache, transaction and issue behavior are unmeasured.",
            "Pairs are numerator over denominator within one list. AAA labels are position controls only.",
            "The two domains have separate results with all outliers retained. No CPU timing is reported.",
        ])
    return info


def main():
    parser = argparse.ArgumentParser(description=__doc__,allow_abbrev=False)
    parser.add_argument("log",type=Path)
    parser.add_argument("--mode",choices=("cpu","verify","measure"),required=True)
    parser.add_argument("--cpu-sha256",required=True)
    parser.add_argument("--shaders",type=Path)
    parser.add_argument("--gpu-hz",type=int,default=GPU_HZ)
    parser.add_argument("--qpc-hz",type=int,default=QPC_HZ)
    parser.add_argument("--out",type=Path)
    args = parser.parse_args()
    try:
        info = audit(read(args.log),mode=args.mode,cpu_sha256=args.cpu_sha256,
                     shaders=shader_pins(args.shaders or args.log.parent),
                     gpu_hz=args.gpu_hz,qpc_hz=args.qpc_hz)
        report = json.dumps(info,sort_keys=True,indent=2,allow_nan=False)
        if args.out:
            with args.out.open("x",encoding="ascii") as f:
                print(report,file=f)
        else:
            print(report)
    except (OSError, ValueError) as exc:
        parser.error(str(exc))


if __name__=="__main__":
    main()
