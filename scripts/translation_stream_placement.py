"""Compare serial D3D12MA placement of a validated stream on WARP.

Run only with the locally built scripts/native/stream/replay.cpp helper.
Preserves allocation lifetimes through final release. No title code, resources
or data. Dedicated byte charges are fixed in both arms. No timing claims.
"""
import argparse
from hashlib import sha256
import json
from pathlib import Path
from struct import Struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_stream_replay as stream
from translation_stream_replay import require


ROW = Struct("<IIQQ")
MAGIC = 0x31525453


def workload(path, *, flatten_explicit=False):
    data = bytearray()
    marks = 0
    end = 0

    def collect(us, op, key, a, b):
        nonlocal marks, end
        flags, action = divmod(op, 256)
        if action == 1:
            physical = flags & 7
            if flatten_explicit and physical == stream.HIGH_POOL:
                physical = 0  # 64 KiB non-target. Restore the nominal class by size.
            pool = stream.request_pool(physical, a, b)
            data.extend(ROW.pack(1 + pool, key, a, b))
        elif action in (6, 7):
            data.extend(ROW.pack(7, key, 0, 0))
        elif action == 8 and key == 5:
            marks += 1
            data.extend(ROW.pack(8, marks, us, b))
            end = len(data)

    capture, digest = stream.load(path, observe=collect, allow_high_water=flatten_explicit)
    require(marks == len(capture.samples) and marks >= 2, "missing checkpoints")
    require(capture.samples[0][0] < capture.samples[-1][0], "zero duration")
    require(capture.samples[-1][8] == 0, "relocations require constrained placement")
    require(capture.samples[-1][7][7] == 0, "cancelled requests lack successful placement evidence")
    if flatten_explicit:
        # An explicit page attempt can be followed by a fixed-pool retry.
        # Require a one-to-one request/claim/success history before flattening.
        counts = capture.samples[-1][7]
        require(counts[1] == counts[2] == counts[3] and not counts[4], "failed placements are ambiguous")
    # The final checkpoint, never an unfinished batch, defines the replay.
    return capture, digest, ROW.pack(MAGIC, end // ROW.size, capture.block, 0) + data[:end]


def summarize(capture, output):
    samples = capture.samples
    lines = output.splitlines()
    count = len(samples)
    names = ("matching_classes", "shared_standard", "shared_large", "separate64")
    require(len(lines) == count * len(names), "incomplete or extra placement results")
    result = {}
    arms = []
    for index, name in enumerate(names):
        capacities, blocks = [], []
        for i, source in enumerate(samples):
            line = lines[index * count + i]
            require(len(line) <= 256 and all(x.isascii() and x.isdigit() for x in line.split()),
                    "non-numeric placement result")
            mode, seq, us, charge, cap, num, dedicated, held = map(int, line.split())
            require((mode, seq, us, charge, held) == (index, i+1, source[0], source[2], source[9]),
                    "replay diverged from source ownership")
            require(dedicated == source[5][name][2] and charge <= cap <= 4096*stream.MIB,
                    "unexpected dedicated allocations or capacity")
            fixed = source[2] - sum(p[1] for p in source[6][:5])
            require(num * min(capture.sizes) <= cap - fixed <= num * max(capture.sizes),
                    "block accounting disagrees")
            capacities.append(cap)
            blocks.append(num)
        arms.append(capacities)
        result[name] = {
            "capacity_bytes": stream.describe(samples, capacities),
            "checkpoint_growth_lower_bound": blocks[0] + sum(max(0, b-a) for a, b in zip(blocks, blocks[1:])),
            "last_blocks": blocks[-1],
            "matches_recorded_capacity": sum(cap == s[1] for cap, s in zip(capacities, samples)),
            "matches_independent_best_fit": sum(cap == s[5][name][0] for cap, s in zip(capacities, samples)),
        }
    delta = [b-a for a, b in zip(arms[0], arms[1])]
    large = [b-a for a, b in zip(arms[0], arms[2])]
    split = [b-a for a, b in zip(arms[0], arms[3])]
    return dict(checkpoints=count, attempts=samples[-1][7][1], held=samples[-1][9],
                excluded_tail_rows=capture.rows-capture.last_check, pooled=result,
                shared_minus_separate_bytes=stream.describe(samples, delta) | {"minimum": min(delta)},
                large_minus_separate_bytes=stream.describe(samples, large) | {"minimum": min(large)},
                large_higher_capacity=sum(x > 0 for x in large), large_lower_capacity=sum(x < 0 for x in large),
                separate64_delta_bytes=stream.describe(samples, split) | {"minimum": min(split)},
                separate64_higher_capacity=sum(x > 0 for x in split), separate64_lower_capacity=sum(x < 0 for x in split),
                higher_capacity=sum(x > 0 for x in delta), lower_capacity=sum(x < 0 for x in delta))


def run(path, exe):
    capture, digest, binary = workload(path)
    exe = exe.resolve(strict=True)
    identity = sha256(exe.read_bytes()).hexdigest()
    process = subprocess.run([str(exe)], input=binary, stdout=subprocess.PIPE, check=True, timeout=240)
    require(identity == sha256(exe.read_bytes()).hexdigest(), "helper changed during replay")
    return dict(scope="serialized placement on WARP, no GPU work or timing", sha256=digest,
                helper_sha256=identity, input_sha256=sha256(binary).hexdigest(),
                stdout_sha256=sha256(process.stdout).hexdigest(),
                **summarize(capture, process.stdout.decode("ascii")))


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("trace", type=Path)
    cli.add_argument("--helper", required=True, type=Path)
    args = cli.parse_args()
    try:
        print(json.dumps(run(args.trace, args.helper), indent=2, allow_nan=False))
    except (ValueError, OSError, subprocess.SubprocessError) as exc:
        cli.error(str(exc))


if __name__ == "__main__":
    main()
