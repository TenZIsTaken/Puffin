"""Check the x64 /FAs listing against the reviewed command loops and all gather lanes."""
import argparse
from hashlib import sha256
from pathlib import Path
import re

EMIT = "??$emit@USink@timing@@@timing@@YAXAEAUSink@0@AEBUJob@0@W4Arm@0@@Z"
RUN = "?run@Runner@timing@@AEAAXAEBUJob@2@IPEBD_N@Z"
PINS = {
    EMIT: "7d9dd1f23589073b39fc21f805323ba2ed212c8f2ad9e0a9827f6e0831969da8",
    RUN: "d7bd3b247e8e37fc4aae24fe0c286cf3a344fcb179bb292c091ff5941f10bf40",
}


def function(text, symbol):
    name = re.escape(symbol)
    match = re.findall(rf"^{name}[ \t]+PROC[^\n]*\n(.*?)^{name}[ \t]+ENDP\b", text, re.M | re.S)
    if len(match) != 1:
        raise ValueError(f"missing or duplicate procedure {symbol}")
    lines = [" ".join(line.partition(";")[0].split()) for line in match[0].splitlines()]
    return [line for line in lines if line]


def gather():
    def location(reg, offset):
        return f"[{reg}+{offset}]" if offset else f"[{reg}]"
    lines = []
    for row in range(4):
        lines.append(f"mov rax, QWORD PTR {location('rdx', 8*row)}")
        for half in range(2):
            lines.append(f"movups xmm{half}, XMMWORD PTR {location('rax', 16*half)}")
            lines.append(f"movups XMMWORD PTR {location('rcx', 32*row + 16*half)}, xmm{half}")
    return [*lines, "ret 0"]


def check(text):
    if function(text, "pack_grid32") != gather():
        raise ValueError("unexpected four-source, eight-vector gather")
    if function(text, "record_grid") != [f"jmp {EMIT}"]:
        raise ValueError("unexpected recorder entry")
    for symbol, pin in PINS.items():
        body = function(text, symbol)
        if sha256("\n".join(body).encode("ascii")).hexdigest() != pin:
            raise ValueError(f"review changes to measured assembly in {symbol}")
        if symbol == EMIT and body.count("call pack_grid32") != 2:
            raise ValueError("expected distinct charged burst and group loops")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("listing", type=Path)
    args = parser.parse_args()
    try:
        with args.listing.open("rb") as file:
            data = file.read(8 * 1024**2 + 1)
        if len(data) > 8 * 1024**2:
            raise ValueError("oversize listing")
        text = data.decode("latin1")
        check(text)
        for old, new in (("[rdx+24]", "[rdx+16]"), ("[rcx+112]", "[rcx+96]"),
                         ("call\tpack_grid32", "call\tnot_gathered"),
                         ("call\trecord_grid", "call\tout_of_scope")):
            try:
                check(text.replace(old, new))
            except ValueError:
                continue
            raise ValueError(f"mutation escaped {old}")
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(f"listing={sha256(data).hexdigest()} gathered=32 loops=2 negatives=4")


if __name__ == "__main__":
    main()
