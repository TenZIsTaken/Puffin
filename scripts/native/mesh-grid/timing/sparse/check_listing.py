"""Check the measured x64 /FAs path and the exact 384-packet scale."""
import argparse
from hashlib import sha256
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import listing as base

PINS = {
    "sparse": ("cd1757d7f38294f9d2389c65ec656bf705d6519171b921d907d729d0c8d3fda2",
               "cfbbfef69eff78e4ece1abcde5d7c4567b5cf9df366b1c246ae843c57372a9c4"),
    "margin": ("d06df9fe1ecd1cf4b5530edbf9bb05faaa5d97140098306f62593a3c6388a001",
               "26daff8a8a2844628e3ca7857611f1c6a2d1fa6a23f452d0f9798a37f726999d"),
}


def constants(text, label, expected):
    pos = list(re.finditer(r"^" + re.escape(label) + r"[ \t]+DD\b", text, re.M))
    if len(pos) != 1:
        raise ValueError(f"ambiguous constants {label}")
    rows = text[pos[0].start():pos[0].start()+1024].splitlines()[:len(expected)]
    data = re.findall(r"\bDD[ \t]+([0-9a-f]+)H\b", "\n".join(rows))
    if [int(s, 16) for s in data] != expected:
        raise ValueError(f"wrong constants {label}")


def check(text, mode):
    if base.function(text, "pack_grid32") != base.gather():
        raise ValueError("unexpected four-source, eight-vector gather")
    if base.function(text, "record_grid") != [f"jmp {base.EMIT}"]:
        raise ValueError("unexpected recorder")
    body = "\n".join(base.function(text, base.EMIT))
    query = "\n".join(base.function(text, base.RUN))
    if (sha256(body.encode()).hexdigest(), sha256(query.encode()).hexdigest()) != PINS[mode]:
        raise ValueError("re-audit measured assembly before accepting this build")
    if body.count("call pack_grid32") != 2 or body.count("+15360]") != 3:
        raise ValueError("incorrect gather call count or 384 x 40-byte packet spans")
    constants(text, "?centers@low@timing@@3QBUPoint@grid@@B", [128, 128, 136, 32, 146, 32, 152, 44])
    if mode == "margin":
        for name, expected in (("bodyClip", [2, 0, 3, 1]), ("fullClip", [0, 0, 8, 1])):
            constants(text, f"?{name}@margin@timing@@3UtagRECT@@B", expected)
        if not body.index("?fullClip@") < body.rindex("[rax+168]") < body.rindex("[rax+632]"):
            raise ValueError("missing common scissor restore before terminal draw")
    else:
        for old, new in ((15360, 3840), (15376, 3856), (15344, 3824)):
            body = body.replace(f"+{old}]", f"+{new}]")
        if sha256(body.encode()).hexdigest() != base.PINS[base.EMIT]:
            raise ValueError("sparse path differs from scaled original")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("listing", type=Path)
    parser.add_argument("--mode", choices=PINS, default="margin")
    args = parser.parse_args()
    try:
        with args.listing.open("rb") as f:
            data = f.read(8 * 1024**2 + 1)
        if len(data) > 8 * 1024**2:
            raise ValueError("oversize listing")
        text = data.decode("latin1")
        check(text, args.mode)
        for old, new in (("+15376]", "+15336]"), ("+15344]", "+15352]"),
                         ("[rcx+112]", "[rcx+96]"), ("call\tpack_grid32", "call\tdropped"),
                         ("DD\t098H", "DD\t099H")):
            try:
                check(text.replace(old, new), args.mode)
            except ValueError:
                continue
            raise ValueError(f"mutation escaped {old}")
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(f"listing={sha256(data).hexdigest()} mode={args.mode} packets=384 negatives=5")


if __name__ == "__main__":
    main()
