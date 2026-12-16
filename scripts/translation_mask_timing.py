"""Validate mask_walk --measure or --verify against a pinned, separate --cpu run.

Supply the raw CPU file's SHA-256 and independently established device values.
No receipt can establish the execution of the original game shader. This
synthetic projection tests the matched merge, signed record predicate and
ordered mask consumer. It excludes the floating-point gates at 156 and 160.
"""
import argparse
from collections import Counter
from functools import cache
from hashlib import sha256
import json
from pathlib import Path
import re
from statistics import fmean, median
import struct


ORDERS = ("ABC", "CBA", "BCA", "ACB", "CAB", "BAC")
BUFFERS = ("records", "directory", "mapping", "edge", "sparse", "dense")
DOMAINS = ("sparse", "dense")
JOBS, TRACED = 32, 24
ARMS, BLOCKS, BATCH = "ABC", 12, 4
PAIRS = ("BA", "CA", "CB")
CPU_LINES = 6 + len(BUFFERS) + JOBS + 1
PREFLIGHT_LINES = CPU_LINES + 2 + JOBS + 1
SAMPLES = BLOCKS * len(DOMAINS) * 2
MAX_LOG = 128 * 1024
SHA = re.compile("[0-9a-f]{64}")
DECIMAL = re.compile("0|[1-9][0-9]{0,19}")


def require(test, reason):
    if not test:
        raise ValueError(reason)


def digest(data):
    return sha256(data).hexdigest()


def lines(raw):
    require(isinstance(raw, bytes) and 0 < len(raw) <= MAX_LOG and raw.endswith(b"\n"),
            "truncated or oversized receipt")
    text = raw.decode("ascii")
    if "\r" in text:
        require(text.count("\r\n") == text.count("\n"), "mixed line endings")
        text = text.replace("\r\n", "\n")
    require("\r" not in text, "mixed or invalid line endings")
    return text[:-1].split("\n")


def fields(line, names):
    parts = line.split(" ")
    keys = names.split()
    require(len(parts) == len(keys), f"field count for {keys[0]}")
    result = {}
    for name, part in zip(keys, parts):
        key, _, value = part.partition("=")
        require(key == name and value, f"expected field {name}")
        result[name] = value
    return result


def number(text, *, signed=False):
    require(DECIMAL.fullmatch(text), "noncanonical integer")
    n = int(text)
    require(n < (1 << (63 if signed else 64)), "integer out of range")
    return n


def ticks(text, count, *, signed=False):
    parts = text.split(",")
    require(len(parts) == count, "timestamp count")
    return [number(v, signed=signed) for v in parts]


def shape(job):
    trace = int(job < TRACED)
    groups = 8 if trace else 256
    return trace, groups, 8 + groups * (32 * 4 + trace * 256 * 28)



# Generate the logical payload independently. No binary, C++ runner or
# shader is loaded. All arithmetic on shader registers is modulo 2**32.
MASK = 0xffffffff
PATHS = ("visits", "skip84", "skip511", "match9", "match10", "used", "arm231", "arm260")


def scramble(v):
    v = ((v ^ v >> 16) * 0x7feb352d) & MASK
    v = ((v ^ v >> 15) * 0x846ca68b) & MASK
    return v ^ v >> 16


def encoded(words):
    return struct.pack(f"<{len(words)}I", *words)


def planes(variant):
    image = [0xadc53769] * (9 * 256 * 4)
    edge = (0x70000, 0x10005, MASK, 0x70007, 0, 0, 0x30002, 0x70000)
    for g in range(256):
        lo = g % (7 if variant == 1 else 5)
        hi = lo + (1 if variant == 1 else 3)
        image[4*g] = edge[g] if not variant and g < len(edge) else (hi << 16) | lo
        for z in range(8):
            v = scramble(0x87889443 + z * 256 + g)
            mask = v | v >> 13
            if variant == 1:
                mask = 1 << (v & 31)
                if g % 3 == 0:
                    mask |= 1 << ((v >> 8) & 31)
            elif not variant:
                mask = {0: MASK, 3: 1 << 31, 4: 0, 5: 1, 7: 0x80000001}.get(g, mask)
            image[4 * (g + 256 * (z + 1))] = mask
    return image


def biased(logical, poison):
    # Each duplicate is surrounded by poison. Its logical byte bias
    # and physical view start cancel, including all 16 combinations.
    return [v for bias in range(4)
            for v in [poison] * (4 + bias) + logical + [poison] * (8 - bias)]


def visit(job, ident, records, directory, remap):
    # Compare complete individual trace rows rather than fold values only.
    row = [0] * 28
    row[0] = ident
    base = 128 * ident
    entry = [0] * 22 if job == 21 or (job == 19 and ident >= 64) else directory[base:base + 22]
    row[1] = entry[21]
    if row[1] & 511 != 511:
        row[2] = entry[4]
        row[3] = (row[2] >> 9) & 511
        if row[3] != 511:
            key = remap.get(row[3], row[3])
            require(0 <= key < 512, "signed record predicate")
            start = 34 * key
            extent = 0 if job == 20 else 64 * 34 + 8 if job == 18 else len(records)
            physical = start + (4 if job == 23 else 0)
            record = records[physical:physical + min(34, max(0, extent - start))]
            record += [0] * (34 - len(record))
            row[4:10] = [key, record[0], record[24], record[28], entry[5], entry[6]]
            row[10:12] = [260 if (record[0] & 3) == 3 else 231, 1]
            row[12:24] = record[4:16]
            row[24:27] = record[23], record[25], record[1]
    components = []
    for a, b, c, d, e, f, h in (row[i::4] for i in range(4)):
        pair = (a * 0x85ebca6b + b) ^ (c * 0x9e3779b9 + d)
        components.append((pair + e * 0xc2b2ae35 + f) ^ (h * 0x27d4eb2d))
    x, y, z, w = components
    row[27] = ((x + y * 3) ^ (z * 17 + w * 67)) & MASK
    return row


def predict(job, records, directory, texture):
    trace, groups, words = shape(job)
    salt = int(job != 16) if trace else (job << 8) | (job & 1)
    remap = {7: 401} if job == 17 else {7: 401, 19: 433}
    table = [visit(job, i, records, directory, remap if salt & 1 else {}) for i in range(256)]
    output = [0xbad0cafe] * words
    counts = dict.fromkeys(PATHS, 0)
    for g in range(groups):
        header = 0 if job == 22 else texture[4*g]
        lo, hi = header & 65535, header >> 16
        # Assemble one 256-bit number, then enumerate set positions in
        # increasing order. This includes lane 31 and reversed bounds.
        bitmap = 0
        if job != 22 and header != MASK:
            for z in range(lo, hi + 1):
                bitmap |= texture[4 * (g + 256 * (z + 1))] << (32 * z)
        codes = []
        while bitmap:
            ident = (bitmap & -bitmap).bit_length() - 1
            bitmap &= bitmap - 1
            row = table[ident]
            codes.append(row[27])
            counts["visits"] += 1
            if row[10] == 0:
                counts["skip84" if row[1] & 511 == 511 else "skip511"] += 1
            else:
                counts[f"arm{row[10]}"] += 1
                if row[3] in remap:
                    counts["match9" if row[3] == 7 else "match10"] += 1
                    counts["used"] += salt & 1
            if trace:
                start = 4 + 128 * groups + 28 * (g * 256 + ident)
                output[start:start + 28] = row
        for lane in range(32):
            seed = (0x9e3779b9 * (lane + 1) ^ g ^ salt) & MASK
            x, y = seed, MASK ^ seed
            for weight, code in enumerate(codes, 1):
                x = (x ^ code) * 16777619 & MASK
                y += (code ^ seed) * weight
            start = 4 + 4 * (g * 32 + lane)
            output[start:start + 4] = x, y & MASK, len(codes), header
    return (f"case={job} trace={trace} groups={groups} words={words} "
            + " ".join(f"{k}={counts[k]}" for k in PATHS) + " sha256=" + digest(encoded(output)))


@cache
def oracle_lines():
    records = [0x3f000000 | (scramble(i + 1) & 0x7fffff) for i in range(512 * 34)]
    directory = [0x3f000000 | (scramble(i ^ 0xc3b2a153) & 0x7fffff) for i in range(256 * 128)]
    for i in range(256):
        key = 511 if i % 19 == 3 else {1: 7, 2: 19}.get(i % 13, (73*i + 17) % 511)
        directory[128*i + 21] = 0x3f000000 | (511 if i % 17 == 0 else i)
        directory[128*i + 4] = 0x3f000000 | (key << 9) | i
    mapping = [0] * 128
    mapping[36:38] = mapping[100:102] = 7, 401
    mapping[40:42], mapping[104:106] = (19, 433), (7, 433)
    textures = [planes(i) for i in range(3)]
    result = []
    inputs = [biased(records, 0x451cbadc), biased(directory, 0x4600cafe), mapping, *textures]
    for name, values in zip(BUFFERS, inputs):
        data = encoded(values)
        result.append(f"buffer={name} bytes={len(data)} sha256={digest(data)}")
    for j in range(JOBS):
        if 0 < j < 16:
            # The first sixteen leave all logical inputs and salt unchanged.
            result.append(result[len(BUFFERS)].replace("case=0 ", f"case={j} ", 1))
        else:
            variant = 0 if j < TRACED else 1 + (j - TRACED) // BATCH
            result.append(predict(j, records, directory, textures[variant]))
    return tuple(result)


def cpu_cases(rows):
    require(len(rows) == CPU_LINES and rows[-1] == "cpu_complete=1 jobs=32", "CPU coverage")
    for i, expected in enumerate(oracle_lines(), 6):
        require(rows[i] == expected, f"independent input or result mismatch at CPU line {i + 1}")
    shaders = {}
    for i, row in enumerate(rows[:6]):
        name = f"cs{i // 2}{i % 2}"
        data = fields(row, "shader sha256")
        require(data["shader"] == name and SHA.fullmatch(data["sha256"]), "shader identity")
        shaders[name] = data["sha256"]
    require(len(set(shaders.values())) == 6, "substituted shader")
    inputs = {}
    for name, row in zip(BUFFERS, rows[6:]):
        data = fields(row, "buffer bytes sha256")
        size = number(data["bytes"])
        require(name == data["buffer"] and SHA.fullmatch(data["sha256"]) and size > 0,
                "input identity")
        inputs[name] = dict(bytes=size, sha256=data["sha256"])
    require(len({d["sha256"] for d in inputs.values()}) == len(inputs), "duplicate inputs")
    cases = []
    for job, row in enumerate(rows[6 + len(BUFFERS):-1]):
        data = fields(row, "case trace groups words visits skip84 skip511 match9 match10 used arm231 arm260 sha256")
        pin = data.pop("sha256")
        item = {key: number(value) for key, value in data.items()}
        require(item["case"] == job and SHA.fullmatch(pin), f"case {job} identity")
        require((item["trace"], item["groups"], item["words"]) == shape(job), f"case {job} extent")
        matched = item["match9"] + item["match10"]
        taken = item["arm231"] + item["arm260"]
        require(item["visits"] == item["skip84"] + item["skip511"] + taken
                and item["visits"] <= item["groups"] * 256, f"case {job} visits")
        require(matched <= taken and item["used"] in (0, matched), f"case {job} remaps")
        cases.append(dict(item, sha256=pin))
    return shaders, inputs, cases


def preflight(rows, cpu, *, cpu_sha256, core_sha256, gpu_hz, qpc_hz, adapter, wave=32, agility=620):
    require(len(rows) == PREFLIGHT_LINES, "preflight length")
    require(isinstance(adapter, str) and re.fullmatch("[0-9a-f]{1,4}:[0-9a-f]{1,4}", adapter),
            "expected adapter")
    for key, value, limit in (("GPU", gpu_hz, 64), ("QPC", qpc_hz, 63)):
        require(type(value) is int and 0 < value < (1 << limit), f"expected {key} frequency")
    require(gpu_hz <= 100_000_000_000, "GPU frequency exceeds runner bound")
    require(type(wave) is int and wave == 32 and type(agility) is int and agility == 620,
            "workload requires wave32 and Agility 620")
    require(isinstance(core_sha256, str) and SHA.fullmatch(core_sha256), "expected Agility digest")
    trusted = lines(cpu)
    require(digest(cpu) == cpu_sha256, "CPU digest")
    require(rows[:CPU_LINES] == trusted, "CPU and device receipts disagree")
    shaders, inputs, cases = cpu_cases(trusted)
    require(rows[CPU_LINES] == f"adapter={adapter} wave={wave} gpu_hz={gpu_hz}", "adapter, wave or GPU clock")
    require(rows[CPU_LINES + 1] == f"agility={agility} core_sha256={core_sha256} qpc_hz={qpc_hz}",
            "Agility version, binary or QPC clock")
    words = 0
    for j, case in enumerate(cases):
        order = ORDERS[j % len(ORDERS)]
        invocations = 32 * case["groups"]
        verified = 3 * case["words"]
        expected = (f"checked={j} order={order} fence={j + 2} invocations={invocations} "
                    f"verified_words={verified} sha256={case['sha256']}")
        require(rows[CPU_LINES + 2 + j] == expected, f"preflight job {j}")
        words += verified
    require(rows[-1] == f"preflight_words={words} complete=1", "preflight completion")
    return dict(cpu_sha256=cpu_sha256, core_sha256=core_sha256, adapter=adapter, wave=wave,
                agility=agility, gpu_hz=gpu_hz, qpc_hz=qpc_hz, shaders=shaders, inputs=inputs,
                cases=cases, preflight_words=words, last_fence=JOBS + 1)


def verify_preflight(raw, cpu, *, cpu_sha256, core_sha256, gpu_hz, qpc_hz, adapter, wave=32, agility=620):
    """Consume exactly the --verify prefix, ending with the preflight footer and newline."""
    result = preflight(lines(raw), cpu, cpu_sha256=cpu_sha256, core_sha256=core_sha256,
                       gpu_hz=gpu_hz, qpc_hz=qpc_hz, adapter=adapter, wave=wave, agility=agility)
    return dict(result, log_sha256=digest(raw), mode="verify")


def schedule(index):
    block, step = divmod(index, 4)
    domain = step // 2 ^ (block & 1)
    control = ((step & 1) ^ (block // 6) ^ domain) != 0
    return block, domain, control, ORDERS[(block + 3 * domain) % len(ORDERS)]


def observations(rows, info):
    last_gpu, last_cpu = 0, 0
    total = 0
    gpu, qpc = info["gpu_hz"], info["qpc_hz"]
    data = []
    for index, line in enumerate(rows[:-1]):
        block, domain, control, order = schedule(index)
        actual = "AAA" if control else order
        first = TRACED + BATCH * domain
        words = sum(info["cases"][i]["words"] for i in range(first, first + BATCH)) * 3
        fence = info["last_fence"] + index + 1
        expected = (f"sample={index} block={block} domain={domain} control={int(control)} "
                    f"order={order} actual={actual} fence={fence} ")
        require(line.startswith(expected), f"schedule or fence at sample {index}")
        f = fields(line[len(expected):], "ticks qpc verified_words")
        require(f["verified_words"] == str(words), f"verified words at sample {index}")
        stamps = ticks(f["ticks"], 6)
        wall = ticks(f["qpc"], 3, signed=True)
        require(0 < wall[0] and last_cpu <= wall[0] < wall[1] < wall[2], f"QPC order at sample {index}")
        last_cpu = wall[2]
        elapsed = {}
        for position, arm in enumerate(order):
            start, end = stamps[2 * position:2 * position + 2]
            require(last_gpu <= start < end, f"GPU order at sample {index}, slot {position}")
            elapsed[arm] = end - start
            last_gpu = end
        record, wait = wall[1] - wall[0], wall[2] - wall[1]
        span = stamps[-1] - stamps[0]
        data.append(dict(
            sample=index, block=block, domain=DOMAINS[domain], control=control,
            order=order, actual=actual, fence=fence, verified_words=words,
            ticks=[str(t) for t in stamps], qpc=[str(t) for t in wall],
            elapsed_ticks=elapsed,
            us_per_dispatch={a: t * 1e6 / (BATCH * gpu) for a, t in elapsed.items()},
            record_us=record * 1e6 / qpc,
            execute_to_fence_us=wait * 1e6 / qpc,
            gpu_span_us=span * 1e6 / gpu,
            untimed_gpu_gap_ticks=span - sum(elapsed.values()),
            # Different clocks, no calibration. Preserve apparent inversions.
            gpu_span_exceeds_qpc_by_over_one_tick=span * qpc > (wait + 1) * gpu,
        ))
        total += words
    require(rows[-1] == f"timed_words={total} blocks={SAMPLES} dispatches={SAMPLES * BATCH * 3} complete=1",
            "measurement completion")
    return data, total


def describe(values):
    return dict(n=len(values), minimum=min(values), median=median(values),
                mean=fmean(values), maximum=max(values))


def paired(rows, left, right):
    values = [r["elapsed_ticks"] for r in rows]
    deltas = [v[left] - v[right] for v in values]
    ratios = [v[left] / v[right] for v in values]
    return dict(
        numerator=left, denominator=right, delta_ticks=deltas, ratios=ratios,
        lower=sum(d < 0 for d in deltas), tied=deltas.count(0), higher=sum(d > 0 for d in deltas),
        ratio_of_totals=sum(v[left] for v in values) / sum(v[right] for v in values),
        distribution=describe(ratios),
        by_order={o: [ratios[i] for i, r in enumerate(rows) if r["order"] == o] for o in ORDERS},
    )


def summary(rows):
    require([r["block"] for r in rows] == list(range(BLOCKS))
            and Counter(r["order"] for r in rows) == Counter(ORDERS * 2), "unbalanced blocks")
    times = [r["us_per_dispatch"] for r in rows]
    positions = [describe([t[r["order"][pos]] for t, r in zip(times, rows)]) for pos in range(3)]
    slots = [p["median"] for p in positions]
    return dict(
        samples=[r["sample"] for r in rows],
        label_us_per_dispatch={arm: describe([t[arm] for t in times]) for arm in ARMS},
        position_us_per_dispatch=positions, max_min_position_median_ratio=max(slots) / min(slots),
        paired={p: paired(rows, *p) for p in PAIRS},
        whole_list_us={field: describe([r[field] for r in rows])
                       for field in ("record_us", "execute_to_fence_us", "gpu_span_us")},
    )


def domain_summary(rows):
    real = [r for r in rows if not r["control"]]
    null = [r for r in rows if r["control"]]
    result = dict(treatments=summary(real), all_A_positions=summary(null))
    require(all(r["order"] == n["order"] and abs(r["sample"] - n["sample"]) == 1
                for r, n in zip(real, null)), "unmatched controls")
    # Diagnostic only. Do not subtract the matched nulls from raw outcomes.
    result["control_first"] = [n["sample"] < r["sample"] for r, n in zip(real, null)]
    result["paired_ratio_over_all_A_ratio"] = {
        pair: [a/b for a, b in zip(result["treatments"]["paired"][pair]["ratios"],
                                  result["all_A_positions"]["paired"][pair]["ratios"])]
        for pair in PAIRS
    }
    return result


def audit(raw, cpu, *, cpu_sha256, core_sha256, gpu_hz, qpc_hz, adapter, wave=32, agility=620):
    rows = lines(raw)
    require(len(rows) == PREFLIGHT_LINES + SAMPLES + 1, "measurement length")
    info = preflight(rows[:PREFLIGHT_LINES], cpu, cpu_sha256=cpu_sha256, core_sha256=core_sha256,
                     gpu_hz=gpu_hz, qpc_hz=qpc_hz, adapter=adapter, wave=wave, agility=agility)
    samples, total = observations(rows[PREFLIGHT_LINES:], info)
    results = {name: domain_summary([r for r in samples if r["domain"] == name]) for name in DOMAINS}
    info.update(
        mode="measure", log_sha256=digest(raw), last_fence=samples[-1]["fence"],
        timed_words=total, dispatches_per_interval=BATCH, samples=samples, domains=results,
        clock_warnings=[r["sample"] for r in samples if r["gpu_span_exceeds_qpc_by_over_one_tick"]],
        arms=dict(A="indexed", B="fixed raw", C="wave-cooperative fixed"),
        scope=[
            "Synthetic mask walk. No original shader, full-game, or native parity claim.",
            "One GPU interval covers four dispatches and the UAV to COPY_SOURCE transition.",
            "Position controls run A under every label. Ratios retain every positional control and loss.",
            "QPC covers all arms and readback copies in a list. The clocks have no common calibration.",
            "The signed branch uses nonnegative chosen records. Floating-point gates 156 and 160 are absent.",
            "Case digests cover traced cases and summaries. Timed comparisons rely on the runner's checks.",
        ],
    )
    return info


def read(path):
    with path.open("rb") as stream:
        return stream.read(MAX_LOG + 1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--cpu", required=True, type=Path, help="separate --cpu receipt")
    parser.add_argument("--cpu-sha256", required=True, help="predeclared digest of raw --cpu file bytes")
    parser.add_argument("--core-sha256", required=True, help="expected D3D12Core.dll digest")
    parser.add_argument("--adapter", required=True)
    parser.add_argument("--gpu-hz", required=True, type=int)
    parser.add_argument("--qpc-hz", required=True, type=int)
    parser.add_argument("--verify-only", action="store_true", help="require exactly the --verify output")
    args = parser.parse_args()
    try:
        check = verify_preflight if args.verify_only else audit
        result = check(read(args.log), read(args.cpu), cpu_sha256=args.cpu_sha256,
                       core_sha256=args.core_sha256, adapter=args.adapter,
                       gpu_hz=args.gpu_hz, qpc_hz=args.qpc_hz)
        print(json.dumps(result, indent=2, allow_nan=False))
    except (ValueError, OSError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
