"""Replay compact D3D12MA placement on WARP using the PUFFIN_STREAM_BORROW helper.

Serial allocation requests and final releases through the last complete census.
Only the layout and growth gate are simulated. No game, driver timing or GPU work.
"""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_stream_placement import MAGIC, ROW, workload
from translation_stream_replay import MIB, blocks, describe, require


TOP = 32 * MIB


def compact(data):
    """Refuse inputs where changing the top block may change a dedicated decision."""
    magic, length, _, unused = ROW.unpack_from(data)
    require(magic == MAGIC and not unused and len(data) == (length+1)*ROW.size, "invalid workload")
    for op, _, size, _ in ROW.iter_unpack(data[ROW.size:]):
        if op <= 6:
            require(1 <= op <= 5 and size <= blocks(TOP)[op - 1], "incompatible or dedicated allocation")
    return ROW.pack(MAGIC, length, TOP, 0) + data[ROW.size:]


def summarize(samples, output):
    lines = output.splitlines()
    n = len(samples)
    require(len(lines) == n*4, "incomplete or extra placement output")
    results = {}
    for mode, gate in enumerate(("always_denied", "always_denied", "deny_from_1GiB", "deny_from_1GiB")):
        caps = []
        previous = (0, 0, 0, 0)
        for i, source in enumerate(samples):
            line = lines[n * mode + i]
            require(len(line) <= 256 and all(s.isascii() and s.isdigit() for s in line.split()),
                    "invalid placement row")
            retry, probes, hits, borrowed, arm, seq, us, live, cap, count, dedicated, held = map(int, line.split())
            require((arm, seq, us, live, held, dedicated) == (mode, i+1, source[0], source[2], source[9], 0),
                    "replay diverged from source")
            require(live <= cap <= 4096*MIB and count*8*MIB <= cap <= count*TOP,
                    "invalid compact capacity")
            current = (retry, probes, hits, borrowed)
            require(all(x <= y for x, y in zip(previous, current)), "nonmonotonic counts")
            require(hits <= probes <= hits + retry and hits*65536 <= borrowed <= hits*4*MIB,
                    "invalid probe totals")
            require(arm % 2 or probes == 0, "control probed sibling pools")
            previous = current
            caps.append(cap)
        summary = dict(capacity_bytes=describe(samples, caps), growth_retries=retry, probes=probes,
                       placements=hits, borrowed_bytes=borrowed)
        if mode % 2 == 0:
            results[gate] = dict(control=summary)
            baseline = caps
        else:
            delta = [after-before for before, after in zip(baseline, caps)]
            results[gate].update(candidate=summary, capacity_delta_bytes=describe(samples, delta) |
                                 {"minimum": min(delta)}, higher=sum(d > 0 for d in delta),
                                 lower=sum(d < 0 for d in delta))
    return results


def run(path, exe):
    capture, digest, data = workload(path, flatten_explicit=True)
    rows = compact(data)
    exe = exe.resolve(strict=True)
    identity = sha256(exe.read_bytes()).hexdigest()
    raw = subprocess.run([str(exe)], input=rows, stdout=subprocess.PIPE, check=True, timeout=240).stdout
    require(identity == sha256(exe.read_bytes()).hexdigest(), "helper changed during replay")
    return dict(scope="compact 32 MiB WARP, modeled gates, no timing or physical residency measurement",
                sha256=digest, helper_sha256=identity, input_sha256=sha256(rows).hexdigest(),
                stdout_sha256=sha256(raw).hexdigest(), checkpoints=len(capture.samples),
                requests=capture.samples[-1][7][1], excluded_tail=capture.rows-capture.last_check,
                gates=summarize(capture.samples, raw.decode("ascii")))


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("trace", type=Path)
    cli.add_argument("--helper", required=True, type=Path)
    args = cli.parse_args()
    try:
        print(json.dumps(run(args.trace, args.helper), indent=2, allow_nan=False))
    except (ValueError, OSError, subprocess.SubprocessError) as exc:
        cli.error(str(exc))
