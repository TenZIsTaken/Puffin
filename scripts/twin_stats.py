"""Check one complete paired depth/stencil fixture and describe block timings."""

import argparse
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import replay_stats as replay


MODES = {
    ("true", "true"): "R16_UINT to D24S8",
    ("false", "true"): "R32_FLOAT to D24S8",
    ("false", "false"): "R32_FLOAT to D32S8",
}
ROW = re.compile(
    r"steps=(true|false) d24=(true|false) width=(\d+) height=(\d+) mip=(\d+) slice=(\d+) "
    r"phase=(\w+) block=(\d+) hz=(\d+) ticks=\[(\d+), (\d+), (\d+), (\d+)\]"
)


def expected(blocks):
    for mode in MODES.values():
        yield mode, (257, 257, 1, 1), "preflight", 0
        grid = (1712, 960, 0, 0)
        yield mode, grid, "preflight", 0
        for block in range(4):
            yield mode, grid, "warm", block
        for block in range(blocks):
            yield mode, grid, "aa", block
            yield mode, grid, "ab", block


def analyze(lines, blocks):
    if blocks < replay.MIN_BLOCKS or blocks % 2:
        raise ValueError("supply the even PUFFIN_TWIN_BLOCKS count of at least eight")
    schedule = expected(blocks)
    complete = False
    hz = adapter = None
    samples = {mode: {"aa": [], "ab": []} for mode in MODES.values()}
    for number, line in enumerate(lines, 1):
        if "adapter=" in line:
            if adapter or complete:
                raise ValueError("multiple runs")
            adapter = line.partition("adapter=")[2].strip()
        elif "steps=" in line:
            match = ROW.fullmatch(line.strip())
            if not adapter or not match or complete:
                raise ValueError(f"unexpected sample at line {number}")
            steps, d24, w, h, mip, layer, phase, block, frequency, *ticks = match.groups()
            mode = MODES.get((steps, d24))
            key = (mode, tuple(map(int, (w, h, mip, layer))), phase, int(block))
            if next(schedule, None) != key:
                raise ValueError(f"unexpected mode, grid, phase or order at line {number}")
            hz = hz or replay.positive_u64(frequency, "frequency")
            if hz != int(frequency):
                raise ValueError("frequency changed")
            for value in ticks:
                t = replay.positive_u64(value, "ticks")
                if phase in ("aa", "ab"):
                    samples[mode][phase].append(replay.Sample(t, None, None))
        elif "test result:" in line:
            if complete or next(schedule, None) or "test result: ok. 1 passed; 0 failed;" not in line:
                raise ValueError("incomplete, failed or mixed tests")
            complete = True
    if not complete:
        raise ValueError("missing successful test result")

    modes = {}
    for mode, phases in samples.items():
        result = {}
        for phase, rows in phases.items():
            summary = replay.summarize(rows, hz)
            summary["restore_us"] = summary.pop("dispatch_us")
            result[phase] = summary
        modes[mode] = result
    return {
        "scope": "Synthetic direct-queue paired restore at 1712 x 960.",
        "adapter": adapter, "frequency_hz": hz, "blocks_per_phase": blocks,
        "method": "Median paired block change with a 95% bootstrap interval stratified by order.",
        "verdict": "inconclusive",
        "limitations": ["Clock and VRAM telemetry unavailable per slot.", "No gameplay inference."],
        "modes": modes,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--blocks", type=int, required=True)
    args = parser.parse_args()
    try:
        with args.log.open(encoding="utf-8-sig") as source:
            print(json.dumps(analyze(source, args.blocks), indent=2))
    except (OSError, ValueError) as err:
        parser.error(str(err))


if __name__ == "__main__":
    main()
