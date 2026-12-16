"""Run or verify the isolated Windows CPU-side deferred list experiment.

Use a trusted, release-mode larp-gpu unit test executable built with replay.
Runs no game and executes no GPU commands. Requires Python 3.10+.
"""

import argparse
import hashlib
import math
import os
from pathlib import Path
import re
import statistics
import subprocess


TEST = "list::thin::balance::tests::hardware_matched_deferred_replay"
ARMS = ("2", "4b", "e", "6", "2b", "4", "5b", "5")
METRICS = ("elapsed_ns", "drain_ns", "inline_us", "sleep_us")


def design():
    for shift in (0, 3, 6, 1):
        order = ARMS[shift:] + ARMS[:shift]
        yield from order
        yield from reversed(order)


def settings(arm):
    # The fixture needs only CPU recording, command encoding and scheduling.
    # Keep unrelated inherited diagnostic and capture switches out.
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("LARP_")}
    env.update(
        LARP_DEFER_LISTS="1",
        LARP_THIN_LARGEST_FIRST="1",
        LARP_THIN_WORK="weighted",
        LARP_THIN_DIRECT="1",
        LARP_THIN_PACKED="1",
        LARP_FRAME_PROGRAM="1",
        LARP_THIN_BALANCE=str(int(arm == "e" or arm.endswith("b"))),
    )
    if arm != "e":
        env["LARP_THIN_THREADS"] = arm[0]
    return env


def verify(name, arm):
    text = name.read_text(encoding="utf-8", errors="replace")
    threads = 5 if arm == "e" else int(arm[0])
    steady, background = (2, 4) if arm == "e" else (threads, threads)
    pool = "None" if arm.isdecimal() else (
        f"Some(Pool {{ steady: {steady}, background: {background}, maximum: {threads} }})"
    )
    expected = (
        "matched-deferred lists=32 producers=4 commands=70224 words=271966 "
        f"threads={threads} pool={pool}"
    )
    if expected not in text or "test result: ok. 1 passed; 0 failed" not in text:
        raise ValueError(f"{name}: check topology, executable and test result")
    rows = [
        dict((key, int(value)) for key, value in re.findall(r"(\w+)=(\d+)", line))
        for line in text.splitlines() if "matched-deferred sample=" in line
    ]
    if len(rows) != 24 or any(
        row["sample"] != i or row["chunks"] != 719 or row["pending"] != 32
        or row["drain_ns"] > row["elapsed_ns"] or not all(k in row for k in METRICS)
        for i, row in enumerate(rows)
    ):
        raise ValueError(f"{name}: missing samples or different work")
    return rows


def report(rows):
    print("CPU microseconds per batch. No GPU execution or title input.")
    print("arm    n    mean  median     p95     p99   drain  inline   sleep")
    for arm in ARMS:
        r = rows[arm]
        x = sorted(v["elapsed_ns"] / 1000 for v in r)
        times = [statistics.mean(x), statistics.median(x)]
        times += [x[math.ceil(len(x) * p) - 1] for p in (.95, .99)]
        times += [
            statistics.mean(v[k] for v in r) / (1000 if k.endswith("_ns") else 1)
            for k in METRICS[1:]
        ]
        print(f"{arm:3} {len(r):4}", *(f"{t:7.1f}" for t in times))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--exe", type=Path, help="trusted larp_gpu-*.exe test harness")
    mode.add_argument("--read", action="store_true", help="verify existing logs only")
    args = parser.parse_args()
    if args.exe:
        exe = args.exe.resolve(strict=True)
        if os.name != "nt" or not re.fullmatch(r"larp_gpu-[0-9a-f]+\.exe", exe.name):
            parser.error("expected the Windows larp-gpu test harness")
        args.directory.mkdir(parents=True, exist_ok=False)
        (args.directory / "executable.sha256").write_text(
            hashlib.sha256(exe.read_bytes()).hexdigest() + "  " + exe.name + "\n"
        )
    rows = {arm: [] for arm in ARMS}
    for run, arm in enumerate(design(), 1):
        path = args.directory / f"optReplay-{run:02}-{arm}.log"
        if args.exe:
            with path.open("xb") as log:
                subprocess.run(
                    [exe, "--ignored", "--exact", TEST, "--nocapture", "--test-threads=1"],
                    env=settings(arm), stdout=log, stderr=subprocess.STDOUT,
                    stdin=subprocess.DEVNULL, timeout=120, check=True,
                )
        rows[arm].extend(verify(path, arm))
    report(rows)


if __name__ == "__main__":
    main()
