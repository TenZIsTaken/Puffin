"""Check native draw-record transcripts and regenerate every synthetic scene.

Requires only Python's standard library. Pass one combined stdout/stderr log
or use --mode campaign on a folder with cpu.log, gpu-01.log, measure-01.log.
"""
import argparse
from collections import Counter
from functools import lru_cache
import hashlib
import json
from pathlib import Path
import re
from statistics import median
import struct


U32 = (1 << 32) - 1
U64 = (1 << 64) - 1
ARMS = ("split", "combined", "cbv", "indexed", "native")
FORWARD = ("01423", "12034", "23140", "34201", "40312")
SCHEDULE = FORWARD + tuple(p[::-1] for p in FORWARD)
MAX_LOG = 128 * 1024
SCOPE = ("Synthetic serialized VS+PS scene only. Native also moves uniform material work to VS. "
         "Transcript validation cannot attest to execution, device bytes or game performance.")
PIXEL = struct.Struct("<4I")
ROW = struct.Struct("<24I")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def mix(x):
    x &= U32
    x = ((x ^ (x >> 16)) * 0x7feb352d) & U32
    x = ((x ^ (x >> 15)) * 0x846ca68b) & U32
    return x ^ (x >> 16)


def component(left, right):
    x = (left * 0x9e3779b1 + right) & U32
    return ((x ^ (x >> 16)) * 0x85ebca6b) & U32


def fold(state, group):
    a, b, c, d = state
    w, x, y, z = group
    return component(b, z), component(c, w), component(d, x), component(a, y)


@lru_cache(maxsize=1)
def banks(seed):
    src = b"".join(PIXEL.pack(*(mix(seed + i + j * 0x6a09e667) for j in range(4)))
                   for i in range(16384))
    return hashlib.sha256(src).hexdigest(), src


@lru_cache(maxsize=48)
def scene(seed, number):
    """Scatter each strip's covered samples directly into a cleared image.

    The C++ oracle instead walks the output raster by ownership. Keep only
    digests after each pass. All offsets are byte positions in one raw input.
    """
    _, data = banks(seed)
    prefix = mix(seed ^ ((number + 1) * 0x9e3779b9))
    maps = [(mix(prefix + i) | 1, mix(~(prefix + i))) for i in range(5)]
    stream = hashlib.sha256()
    out = bytearray(512 * 512 * 16)
    tiles, used = set(), set()
    for i in range(4096):
        tile, *elements = ((a * i + b) % 4096 for a, b in maps)
        tiles.add(tile)
        payload = [mix(prefix + i * 20 + j) for j in range(20)]
        payload[0] = (payload[0] & 0xfffff000) | tile
        shift = mix(prefix ^ i) % 4
        addresses = [65536 * bank + 16 * elements[bank] for bank in range(4)]
        addresses = addresses[shift:] + addresses[:shift]
        used.update(addresses)
        stream.update(ROW.pack(*payload, *addresses))
        h = payload[:4]
        for j in range(4, 20, 4):
            h = fold(h, payload[j:j+4])
        for offset in addresses:
            h = fold(h, PIXEL.unpack_from(data, offset))
        sy, sx = divmod(tile, 64)
        for y in range(sy * 8 + 1, sy * 8 + 7):
            for x in range(sx * 8 + 1, sx * 8 + 7):
                j = 512 * y + x
                pixel = fold(h, (x, y, x ^ y, j))
                require(any(pixel), "invisible covered sample")
                PIXEL.pack_into(out, j * 16, *pixel)
    require(len(tiles) == 4096 and used == set(range(0, 262144, 16)), "invalid scene permutation")
    return stream.hexdigest(), hashlib.sha256(out).hexdigest()


class Log:
    def __init__(self, raw, mode):
        require(0 < len(raw) <= MAX_LOG and raw.endswith(b"\n"), "oversized or incomplete receipt")
        lines = raw.decode("utf-8-sig").replace("\r\n", "\n")[:-1].split("\n")
        require(1 <= len(lines) <= 220 and all(s and len(s) <= 512 and s.isprintable() for s in lines),
                "malformed lines")
        self.adapter = None
        if mode != "cpu":
            # The adapter is the only stderr row. A merged capture can put
            # it before buffered stdout or immediately before the device ID.
            positions = [i for i, s in enumerate(lines) if s.startswith("adapter=")]
            require(positions in ([0], [2]), "missing, repeated or misplaced adapter")
            name = lines.pop(positions[0])[8:]
            require(0 < len(name) <= 128 and name == name.strip(), "invalid adapter name")
            self.adapter = name
        self.lines = iter(lines)

    def row(self, tag, fields):
        line = next(self.lines, "")
        fields = fields.split()
        parts = line.split(" ")
        require(parts[0] == tag and len(parts) == len(fields) + 1, f"missing or invalid {tag} row")
        result = {}
        for name, field in zip(fields, parts[1:]):
            key, sep, value = field.partition("=")
            require(sep and name == key and value, f"missing or reordered {tag} field {name}")
            if key in ("queue", "arm", "mode"):
                result[key] = value
            elif key.endswith("_sha256"):
                require(re.fullmatch("[0-9a-f]{64}", value), "invalid SHA-256")
                result[key] = value
            elif key == "luid_high":
                require(re.fullmatch("0|-?[1-9][0-9]{0,9}", value) and -2**31 <= int(value) < 2**31,
                        "invalid signed LUID")
                result[key] = int(value)
            else:
                require(re.fullmatch("0|[1-9][0-9]{0,19}", value) and int(value) <= U64,
                        f"invalid integer {key}")
                result[key] = int(value)
        return result


def hardware(log, hz):
    info = log.row("device", "vendor device luid_high luid_low queue timestamp_hz")
    require(0 < info["vendor"] <= U32 and 0 < info["device"] <= U32 and info["queue"] == "direct"
            and info["luid_low"] <= U32 and (info["luid_low"] or info["luid_high"])
            and 0 < info["timestamp_hz"] <= U64 // 30 and (hz is None or hz == info["timestamp_hz"]),
            "invalid or unexpected adapter or clock")
    bank = log.row("banks", "allocation_bytes staging_setup_bytes heap_slots descriptor_step")
    require(bank["allocation_bytes"] == bank["staging_setup_bytes"] == 262144 and bank["heap_slots"] == 4
            and 0 < bank["descriptor_step"] <= 4096, "wrong bank or heap allocation")
    output = log.row("output", "target_allocation readback_allocation query_readback_allocation")
    require(output["readback_allocation"] == output["target_allocation"] == 4194304
            and output["query_readback_allocation"] == 65536, "unsupported target allocation")
    plans = {}
    for arm, root, size in zip(ARMS, (28, 28, 10, 2, 4), (0, 0, 1048576, 1048576, 393216)):
        plan = log.row("arm=" + arm, "root_dwords upload_capacity upload_allocation")
        require(plan == dict(root_dwords=root, upload_capacity=size, upload_allocation=size),
                f"wrong root or dynamic allocation for {arm}")
        plans[arm] = plan
    return dict(**info, adapter=log.adapter, banks=bank, output=output, plans=plans)


def commands(arm):
    count = 4096
    return dict(draws=1 if arm == "native" else count,
                constants={"split": 2, "combined": 1}.get(arm, 0) * count,
                inline_dwords=20 * count if arm in ("split", "combined") else 0,
                cbvs=count if arm in ("cbv", "indexed") else 0,
                srvs={"native": 2, "indexed": 0}.get(arm, 4 * count),
                upload_bytes={"cbv": 80, "indexed": 112, "native": 96}.get(arm, 0) * count)


def observation(log, number, position, arm, mode, frequency):
    stats = None
    if mode == "gpu":
        stats = log.row("statistics", "arm vertices primitives vs ps")
        require(stats["arm"] == arm and stats["vertices"] == 16384 and stats["primitives"] == 8192
                and stats["vs"] >= 16384 and stats["ps"] >= 147456, "incomplete graphics work")
    tag = "sample" if number else "warm" if mode == "measure" else "verified"
    work = commands(arm)
    fields = "pass position arm " + " ".join(work)
    if number:
        fields += " cpu_ns upload_ns record_submit_ns thread_cycles direct_ticks coarse"
    row = log.row(tag, fields)
    require((row["pass"], row["position"], row["arm"]) == (number, position, arm), "arm or pass order")
    require(all(row[k] == v for k, v in work.items()), "wrong command or upload count")
    if number:
        require(0 < row["cpu_ns"] < 2**63 and row["thread_cycles"] > 0 and row["record_submit_ns"] > 0
                and row["cpu_ns"] == row["upload_ns"] + row["record_submit_ns"]
                and bool(row["upload_ns"]) == bool(row["upload_bytes"]), "invalid CPU interval")
        require(not row["coarse"] and 32 <= row["direct_ticks"] <= frequency * 30,
                "coarse or invalid GPU interval")
        row["direct_ns"] = row["direct_ticks"] * 10**9 / frequency
    if stats:
        row["statistics"] = stats
    return row


def summarize(samples):
    clocks = ("cpu_ns", "upload_ns", "record_submit_ns", "thread_cycles", "direct_ticks", "direct_ns")
    groups = {a: [s for s in samples if s["arm"] == a] for a in ARMS}
    result = {}
    for arm, rows in groups.items():
        result[arm] = {"median": {k: median(s[k] for s in rows) for k in clocks}}
        for baseline in ("split", "native"):
            pairs = list(zip(rows, groups[baseline], strict=True))
            require(all(a["pass"] == b["pass"] for a, b in pairs), "unmatched observations")
            result[arm]["median_paired_ratio_to_" + baseline] = {
                k: median(a[k] / b[k] for a, b in pairs)
                for k in ("cpu_ns", "record_submit_ns", "thread_cycles", "direct_ticks")}
    return result


def parse(raw, *, mode="measure", seed=None, blocks=None, hz=None):
    require(mode in ("cpu", "gpu", "measure") and (mode != "cpu" or hz is None), "unsupported mode")
    log = Log(raw, mode)
    header = log.row("synthetic", "seed blocks tiles covered pixels bank_bytes bank_sha256")
    require(header["tiles"] == 4096 and header["covered"] == 147456 and header["pixels"] == 262144
            and header["bank_bytes"] == 262144, "wrong dimensions")
    require(header["seed"] <= U32 and (seed is None or header["seed"] == seed), "unexpected seed")
    require((blocks is None or header["blocks"] == blocks) and
            header["blocks"] in ((1, 2, 3) if mode == "measure" else (0,)), "unexpected blocks")
    seed, blocks = header["seed"], header["blocks"]
    require(header["bank_sha256"] == banks(seed)[0], "raw material digest mismatch")
    device = None
    scenes, setup, samples = [], [], []
    for number in range(1 + 10 * blocks):
        entry = log.row("scene", "pass rows_sha256 expected_sha256")
        require(entry["pass"] == number, "scene order")
        require((entry["rows_sha256"], entry["expected_sha256"]) == scene(seed, number),
                f"row or output mismatch at pass {number}")
        scenes.append(entry)
        if mode == "cpu":
            break
        if not number:
            device = hardware(log, hz)
        order = "01234" if not number else SCHEDULE[(number - 1) % 10]
        for position, digit in enumerate(order):
            record = observation(log, number, position, ARMS[int(digit)], mode, device["timestamp_hz"])
            (samples if number else setup).append(record)
    end = log.row("pass", "mode seed verified samples coarse_samples")
    require(end == dict(mode=mode, seed=seed, verified=len(setup) + len(samples),
                        samples=blocks * 50, coarse_samples=0) and next(log.lines, None) is None,
            "wrong completion totals or trailing log")
    slots = Counter((s["arm"], s["position"]) for s in samples)
    neighbors = Counter((a["arm"], b["arm"]) for a, b in zip(samples, samples[1:]) if a["pass"] == b["pass"])
    require(all(slots[a, p] == 2 * blocks and neighbors[a, b] == (0 if a == b else 2 * blocks)
                for a in ARMS for p, b in enumerate(ARMS)), "unbalanced arm rotation")
    return dict(scope=SCOPE, score=False, log_sha256=hashlib.sha256(raw).hexdigest(), header=header,
                device=device, scenes=scenes, setup=setup, observations=samples, certificate=end,
                timing=summarize(samples) if samples else None)


def analyze(path, **options):
    with Path(path).open("rb") as stream:
        return parse(stream.read(MAX_LOG + 1), **options)


def campaign(folder, *, cpu_seed=20261216, seed=26783812, blocks=1, hz=None):
    folder = Path(folder)
    cpu = analyze(folder / "cpu.log", mode="cpu", seed=cpu_seed)
    gpu = analyze(folder / "gpu-01.log", mode="gpu", seed=cpu_seed, hz=hz)
    require(cpu["header"] == gpu["header"] and cpu["scenes"] == gpu["scenes"], "different validation inputs")
    measured = analyze(folder / "measure-01.log", mode="measure", seed=seed, blocks=blocks, hz=hz)
    require(gpu["device"] == measured["device"], "device, allocation or timestamp mismatch across sessions")
    return dict(scope=SCOPE, score=False, cpu=cpu, gpu=gpu, measured=measured)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", type=Path)
    parser.add_argument("--mode", choices=("campaign", "cpu", "gpu", "measure"), default="measure")
    parser.add_argument("--seed", type=int)
    parser.add_argument("--blocks", type=int)
    parser.add_argument("--hz", type=int)
    parser.add_argument("--cpu-seed", type=int)
    args = parser.parse_args()
    try:
        options = {k: v for k, v in vars(args).items() if k not in ("mode", "path") and v is not None}
        if args.mode == "campaign":
            result = campaign(args.path, **options)
        else:
            require(args.cpu_seed is None, "--cpu-seed applies to campaign only")
            result = analyze(args.path, mode=args.mode, **options)
        print(json.dumps(result, indent=2, allow_nan=False))
    except (ValueError, OSError) as error:
        parser.error(str(error))
