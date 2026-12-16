"""Refusal checks on the disassembly of the synthetic packed cursor kernels.

Run after structure.py has accepted the same six private binaries. All edits
stay in memory. No mutated binary is constructed or passed to the device.
"""
import argparse
from pathlib import Path
import re
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from structure import Kernel, require

COMMON = (
    (r"(mul i32 %\d+, )912\b", 916),
    (r"(or i32 %\d+, )4\b", 8),
    (r"(@dx\.op\.rawBufferLoad\.i32\([^\n]+i8 )1(?=,)", 3),
    (r"(mul (?:nuw )?(?:nsw )?i32 %\d+, )60\b", 64),
    (r"(add (?:nuw )?(?:nsw )?i32 %\d+, )56\b", 52),
    (r"(lshr i32 %\d+, )24\b", 23),
)
SPECIFIC = {
    "A": ((r"(and i32 %\d+, )24\b", 16),),
    "B": ((r"(lshr i32 %\d+, )8\b", 9), (r"(and i32 %\d+, )3\b", 7)),
    "C": ((r"(or i32 %\d+, )1\b", 3), (r"(lshr i32 %\d+, )8\b", 16)),
}


def mutations(text, trace, arm):
    Kernel(text, trace, arm).verify()
    trials = COMMON + SPECIFIC[arm]
    for pattern, wrong in trials:
        changed = re.sub(pattern, lambda m: m[1] + str(wrong), text, count=1)
        require(changed != text, f"mutation unavailable {pattern}")
        try:
            Kernel(changed, trace, arm).verify()
        except ValueError:
            continue
        raise ValueError(f"accepted mutation of {pattern}")
    return len(trials)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--dxc", type=Path, default="dxc.exe")
    args = parser.parse_args()
    for t in range(2):
        for i, arm in enumerate("ABC"):
            path = (args.folder / f"ms{t}{i}.dxil").resolve()
            text = subprocess.run([str(args.dxc), "-dumpbin", str(path)], capture_output=True,
                                  text=True, check=True, timeout=20).stdout
            print(f"{path.name} rejected={mutations(text, t, arm)}")
