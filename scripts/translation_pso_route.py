"""Merge independent prior draw lists and stall logs into a private key-only route.

Use the output directly with LARP_PSO_ROUTE_HISTORY. Never replace the local
draw list. Supply earlier runs only, outside the evaluation split.
"""

import argparse
from collections import Counter
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_anticipation import read_waits


def ranked_keys(logs, histories):
    # Several title threads or submission lists can observe one stall.
    # Count each log at most once per key, with its longest recorded wait.
    stalls, peak, draws = Counter(), Counter(), Counter()
    for waits in logs:
        observed = set()
        for w in waits:
            observed.add(w.key)
            peak[w.key] = max(peak[w.key], w.end - w.start)
        stalls.update(observed)
    for lines in histories:
        observed = set()
        for line in lines:
            key = line.rstrip("\r\n")
            if not re.fullmatch("[0-9a-f]{32}", key):
                raise ValueError("bad history key")
            observed.add(key)
        draws.update(observed)
    return sorted(stalls.keys() | draws.keys(),
                  key=lambda k: (-stalls[k], -peak[k], -draws[k], k))


def export(logs, histories, output):
    def waits():
        for path in dict.fromkeys(p.resolve() for p in logs):
            with path.open(encoding="utf-8", errors="replace") as stream:
                yield read_waits(stream)

    def files():
        for path in dict.fromkeys(p.resolve() for p in histories):
            with path.open(encoding="ascii") as stream:
                yield stream

    keys = ranked_keys(waits(), files())
    if not keys:
        raise ValueError("no draw or stall keys")
    if len(keys) * 33 > 2 << 20:
        raise ValueError("route exceeds runtime 2 MiB limit")
    # Require a new file. Do not update a donor, local history, or cache.
    with output.open("x", encoding="ascii", newline="\n") as out:
        out.writelines(f"{key}\n" for key in keys)
    return len(keys)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--log", action="append", default=[], type=Path,
                        help="one prior launcher.log per independent session")
    parser.add_argument("--drawn", action="append", default=[], type=Path,
                        help="one prior drawn-pipelines.txt per independent cache")
    parser.add_argument("--output", required=True, type=Path,
                        help="new private file outside game, cache and repository")
    args = parser.parse_args()
    try:
        count = export(args.log, args.drawn, args.output)
    except (OSError, KeyError, ValueError, IndexError) as err:
        parser.error(f"cannot export route ({err})")
    print(f"Wrote {count} distinct private route keys")


if __name__ == "__main__":
    main()
