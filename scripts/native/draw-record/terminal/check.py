"""Decode and independently check private terminal replay transcripts."""

import argparse
import hashlib
import json
from pathlib import Path
import re
from statistics import median
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from translation_native_draw import U32, U64, PIXEL, banks, fold, mix, require, scene


ARMS = ("split", "combined", "native", "run1", "run2", "run4", "run8", "run16", "run32", "run64")
LENGTHS = (0, 0, 0, 1, 2, 4, 8, 16, 32, 64)
LIMIT = 256 * 1024


def witnesses(seed, full):
    """Scatter just the terminal rows into disjoint guard-filled images."""
    _, data = banks(seed)
    key = mix(seed ^ 0x9e3779b9)
    buffers = {n: bytearray(4194304) for n in LENGTHS[4:]}

    def element(row, k):
        return (row * (mix(k) | 1) + mix(~k)) % 4096

    # n=1 is the full oracle image. Every other terminal has an odd ordinal.
    for i in range(1, 4096, 2):
        tile = element(i, key)
        row = [mix(key + 20*i + j) for j in range(20)]
        row[0] = row[0] & 0xfffff000 | tile
        h = row[:4]
        for j in range(4, 20, 4):
            h = fold(h, row[j:j+4])
        for j in range(4):
            bank = (mix(i ^ key) + j) % 4
            address = bank*65536 + element(i, key + bank + 1)*16
            h = fold(h, PIXEL.unpack_from(data, address))
        targets = [out for n, out in buffers.items() if (i+1) % n == 0]
        top, left = divmod(tile, 64)
        for y in range(8*top + 1, 8*top + 7):
            for x in range(8*left + 1, 8*left + 7):
                at = 512*y + x
                value = PIXEL.pack(*fold(h, (x, y, x ^ y, at)))
                for out in targets:
                    out[16*at:16*at+16] = value
    return {1: full, **{n: hashlib.sha256(out).hexdigest() for n, out in buffers.items()}}


class Log:
    def __init__(self, data):
        require(0 < len(data) <= LIMIT and data.endswith(b"\n"), "bad receipt length")
        lines = data.decode("utf-8-sig").replace("\r\n", "\n")[:-1].split("\n")
        require(len(lines) <= 370 and all(0 < len(s) <= 640 and s.isascii() and s.isprintable()
                                        for s in lines), "malformed transcript")
        self.lines = iter(enumerate(lines, 1))
        self.serial, self.cpu, self.gpu = 1, 0, 0

    def read(self, tag, keys):
        index, text = next(self.lines, (0, ""))
        fields = text.split(" ")
        names = keys.split()
        require(fields[0] == tag and len(fields) == 1 + len(names), f"invalid {tag} at {index}")
        out = {}
        for key, pair in zip(names, fields[1:]):
            name, sep, value = pair.partition("=")
            require(key == name and sep and value, f"invalid {key} at {index}")
            if key.endswith("_sha256"):
                require(re.fullmatch(r"[0-9a-f]{64}", value), "digest format")
            elif key == "luid_high":
                require(re.fullmatch(r"0|-?[1-9][0-9]{0,9}", value)
                        and -(1 << 31) <= int(value) < (1 << 31), "signed adapter ID")
                value = int(value)
            elif key not in ("mode", "queue", "arm", "name"):
                require(re.fullmatch(r"0|[1-9][0-9]{0,19}", value) and int(value) <= U64, "integer format")
                value = int(value)
            out[key] = value
        return out


def capacity(a):
    return 524288 if LENGTHS[a] else 393216 if a == 2 else 0


def device_info(log, adapter, hz, qpc):
    d = log.read("device", "vendor device luid_high luid_low queue timestamp_hz qpc_hz")
    require(d["vendor"] == 0x10de and 0 < d["device"] <= 65535 and
            adapter == f'{d["vendor"]:04x}:{d["device"]:04x}' and d["queue"] == "direct" and
            d["luid_low"] <= U32 and (d["luid_low"] or d["luid_high"]) and
            d["timestamp_hz"] == hz and 0 < hz <= U64//30 and
            d["qpc_hz"] == qpc and 0 < qpc < (1 << 63), "device or clock mismatch")
    bank = log.read("banks", "allocation staging")
    require(bank == {"allocation": 262144, "staging": 262144}, "bank allocations")
    output = log.read("output", "target witness readback query")
    require(output == dict(target=4194304, witness=4194304, readback=4194304, query=65536),
            "target or query allocation")
    arms = []
    for i, name in enumerate(ARMS):
        item = log.read("arm", "name root_dwords capacity allocation")
        require(item == dict(name=name, root_dwords=4 if i == 2 else 28, capacity=capacity(i),
                             allocation=capacity(i)), "per-arm identity or allocation")
        arms.append(item)
    return dict(**d, banks=bank, output=output, plans=arms)


def read_arm(log, phase, number, pos, image, restored, hz, qpc):
    # Even Williams order derived by alternating +1,-1,+2,-2,... from the lead.
    digit = (pos+1)//2 if pos % 2 else -(pos//2)
    a = (number - 1 + digit) % 10 if number else pos
    n = LENGTHS[a]
    packets = 4096 // n if n else 0
    sets = packets if n else 0 if a == 2 else 4096
    proof = phase == "verified"
    witness = proof and n != 0
    keys = "pass position arm length direct indirect constants srvs upload fence image_sha256 "
    if proof:
        keys += "inherited vertices primitives vs ps" + (" witness_sha256" if witness else "")
    else:
        keys += "begin published submitted finished cycles start end coarse"
    row = log.read(phase, keys)
    log.serial += 2 + int(witness)  # full clear per target followed by one draw list
    require(row["pass"] == number and row["position"] == pos and row["arm"] == ARMS[a]
            and row["length"] == n and row["fence"] == log.serial and row["image_sha256"] == image,
            "wrong order, fence or image")
    log.serial += 1 + int(witness)  # one verification list per target
    require(row["direct"] == (0 if n else 1 if a == 2 else 4096) and row["indirect"] == packets
            and row["constants"] == sets * (2 if a == 0 else 1)
            and row["srvs"] == (2 if a == 2 else 4*sets) and row["upload"] == capacity(a),
            "work or restoration mismatch")
    if proof:
        strips = 4096 + packets
        require(row["inherited"] == packets and row["vertices"] == strips*4
                and row["primitives"] == strips*2 and row["vs"] and row["ps"] >= 36*strips,
                "incomplete preflight work")
        if witness:
            require(row["witness_sha256"] == restored[n], "post-reset inherited draw mismatch")
    else:
        ticks = row["end"] - row["start"]
        require(log.gpu <= row["start"] < row["end"] and ticks <= 30*hz
                and row["coarse"] == int(ticks < 32), "invalid graphics interval")
        require(log.cpu < row["begin"] <= row["published"] < row["submitted"] <= row["finished"]
                and (row["begin"] < row["published"]) == bool(capacity(a)) and row["cycles"] > 0,
                "invalid CPU interval")
        log.cpu, log.gpu = row["finished"], row["end"]
        row["gpu_us"] = ticks * 1e6 / hz
        row["cpu_us"] = (row["submitted"] - row["begin"]) * 1e6 / qpc
        row["upload_us"] = (row["published"] - row["begin"]) * 1e6 / qpc
        row["through_fence_us"] = (row["finished"] - row["begin"]) * 1e6 / qpc
    return row


def summary(passes):
    if not passes:
        return {}
    result = {}
    for arm in ARMS:
        series = {}
        for key in ("cpu_us", "cycles", "upload_us", "through_fence_us", "gpu_us"):
            values = [p[arm][key] for p in passes]
            cell = {"median": median(values), "min": min(values), "max": max(values)}
            if key != "upload_us":
                for control in ARMS[:3]:
                    ratios = [p[arm][key] / p[control][key] for p in passes]
                    cell["vs_"+control] = dict(median_same_pass_ratio=median(ratios),
                                               faster=sum(x < 1 for x in ratios),
                                               tied=sum(x == 1 for x in ratios),
                                               slower=sum(x > 1 for x in ratios))
            series[key] = cell
        result[arm] = series
    return result


def check(data, mode, seed, blocks, adapter=None, hz=None, qpc=None):
    log = Log(data)
    require(0 <= seed <= U32 and mode in ("cpu", "gpu", "measure") and
            blocks in ((1, 2, 3) if mode == "measure" else (0,)), "invalid requested trial")
    header = log.read("terminal", "mode seed blocks tiles covered bank_sha256")
    require(header == dict(mode=mode, seed=seed, blocks=blocks, tiles=4096, covered=147456,
                           bank_sha256=banks(seed)[0]), "header or bank mismatch")
    device = None
    scenes, proofs, warm, passes = [], [], [], []
    for number in range(10*blocks + 1):
        declaration = log.read("scene", "pass rows_sha256 expected_sha256")
        digest, image = scene(seed, number)
        require(declaration["pass"] == number and declaration["rows_sha256"] == digest
                and declaration["expected_sha256"] == image, "procedural image mismatch")
        scenes.append(declaration)
        if mode == "cpu":
            break
        if not number:
            device = device_info(log, adapter, hz, qpc)
            restored = witnesses(seed, image)
            proofs = [read_arm(log, "verified", number, pos, image, restored, hz, qpc) for pos in range(10)]
            if mode == "gpu":
                break
            warm = [read_arm(log, "warm", number, pos, image, {}, hz, qpc) for pos in range(10)]
        else:
            samples = [read_arm(log, "sample", number, pos, image, {}, hz, qpc) for pos in range(10)]
            passes.append({row["arm"]: row for row in samples})
    footer = log.read("complete", "verified warm samples coarse")
    coarse = sum(row["coarse"] for p in passes for row in p.values())
    require(footer == dict(verified=len(proofs), warm=len(warm), samples=blocks*100, coarse=coarse)
            and next(log.lines, None) is None, "receipt trailer or total mismatch")
    return dict(scope="Synthetic serialized strip scene with no guest resource resolution. "
                      "No gameplay eligibility, frame-rate or device attribution.",
                transcript_sha256=hashlib.sha256(data).hexdigest(),
                score=False, header=header, device=device, scenes=scenes, verified=proofs,
                warm=warm, passes=passes, complete=footer, summary=summary(passes))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("receipt", type=Path)
    parser.add_argument("--mode", required=True, choices=("cpu", "gpu", "measure"))
    parser.add_argument("--seed", type=int, required=True)
    parser.add_argument("--blocks", type=int, default=0)
    parser.add_argument("--adapter", help="Expected PCI vendor:device in lowercase hexadecimal")
    parser.add_argument("--hz", type=int, help="Expected direct queue timestamp frequency")
    parser.add_argument("--qpc", type=int, help="Expected CPU counter frequency")
    args = parser.parse_args()
    try:
        clocks = (args.adapter, args.hz, args.qpc)
        require(all((x is None) == (args.mode == "cpu") for x in clocks),
                "supply --adapter, --hz and --qpc only and always for device receipts")
        with args.receipt.open("rb") as stream:
            raw = stream.read(LIMIT + 1)
        print(json.dumps(check(raw, args.mode, args.seed, args.blocks, *clocks),
                         indent=2, allow_nan=False))
    except (ValueError, OSError) as error:
        parser.error(str(error))
