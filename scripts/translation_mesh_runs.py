"""Validate the three-pair, non-mutating mesh dispatch census, without scoring.

python -IB scripts/translation_mesh_runs.py launcher.log [--frames TICKS] [--out NEW.json]

TICKS is the independent count of thin frame() callbacks from process start.
Only completed 120-tick reports are visible. Without TICKS the last whole
report could be missing. A report covers chunks merged by that boundary,
not necessarily all draws presented during those ticks.
"""
import argparse
from collections import Counter
from datetime import datetime
from hashlib import sha256
import json
from math import gcd
from pathlib import Path
import re


# Frozen driver preflight for eight PSOs: padded MS DWORDs, K, parameter count.
PILOT = {
    "4d13d75c51c8ffca+0fb6c60a7fb33330": (12, 3, 12),
    "adc5c689b0552cc2+64ea0f3428db6a24": (8, 4, 13),
    "b7a81f5b96f4ca93+43e24028d4a1faef": (8, 4, 11),
}
REASONS = ("chunk barrier query fixed indirect other unsupported abandoned missing "
           "no_batch unresolved preparation identity hazard extent view constants table layout").split()
REFUSED_ONLY = {"unsupported", "abandoned", "missing", "no_batch", "unresolved"}
REFUSALS = REFUSED_ONLY | {"query", "fixed", "identity", "hazard", "layout"}
LOWER = (1, 2, 3, 4, 5, 8, 16, 32, 64, 128)
U64 = (1 << 64) - 1
MAX_X = 65_535
SUMMARY = "end calls accepted other_ops indirect_ops profiles groups discarded ended".split()
PROFILE = ("end ms ps rows groups attempts setters changed singles packets words longest "
           "runs weighted tails").split()
ARRAYS = {"discarded": len(REASONS), "ended": len(REASONS), "packets": 3,
          "runs": 10, "weighted": 10, "tails": 10}
LINE = re.compile(
    r"([0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{6}Z)"
    r"  INFO larp_gpu::draw::mesh_runs: mesh dispatch (census|runs) (.+)")
MARKERS = ("larp_gpu::draw::mesh_runs", "mesh dispatch census", "mesh dispatch runs")


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def unsigned(n):
    return type(n) is int and 0 <= n <= U64


def vector(v, n):
    return type(v) is list and len(v) == n and all(map(unsigned, v))


def decode(line):
    match = LINE.fullmatch(line)
    require(match and len(line) <= 4096, "malformed census trace")
    stamp, kind, fields = match.groups()
    datetime.fromisoformat(stamp[:-1])
    names = SUMMARY if kind == "census" else PROFILE
    parts = re.split(r" (?=[a-z_]+=)", fields)
    require(len(names) == len(parts), "missing or extra fields")
    data = {}
    for name, part in zip(names, parts):
        key, sep, raw = part.partition("=")
        require(key == name and sep and raw.count("[") <= 11, "field order or shape")
        if name in ("ms", "ps"):
            require(re.fullmatch(r'"[0-9a-f]{16}"', raw), "pair hash")
            data[name] = raw[1:-1]
        else:
            require(re.fullmatch(r"[0-9, \[\]]+", raw), f"invalid {name}")
            v = json.loads(raw)
            if name == "tails":
                ok = type(v) is list and len(v) == 10 and all(vector(row, 4) for row in v)
            else:
                ok = vector(v, ARRAYS[name]) if name in ARRAYS else unsigned(v)
            require(ok and raw == json.dumps(v), f"noncanonical or out-of-range {name}")
            data[name] = v
    return stamp, kind, data


def lengths(p, k):
    """Prove weighted totals and maximum exactly, without expanding the runs.

    Reserve a witness for the reported maximum. Each remaining residue in a
    bin is a contiguous progression with the same step K, so all sums with
    the right residue between the aggregate bounds can be constructed.
    Return (count, smallest, largest) after constraining one run at a time.
    """
    longest = p["longest"]
    require(1 <= longest <= p["rows"] == sum(p["weighted"]), "maximum or row count")
    bounds = [(1, longest, longest)]
    for i, low in enumerate(LOWER):
        end = LOWER[i+1] - 1 if i+1 < len(LOWER) else U64
        high = min(end, longest)
        counts = p["tails"][i].copy()
        require(sum(counts) == p["runs"][i] and not any(counts[k:]), "tail counts")
        weight = p["weighted"][i]
        if low <= longest <= end:
            require(counts[longest % k], "missing maximum run")
            counts[longest % k] -= 1
            weight -= longest
        intervals = []
        for j, count in enumerate(counts):
            if count:
                lo, hi = low + (j-low) % k, high - (high-j) % k
                require(lo <= hi, "impossible length or remainder")
                intervals.append((count, lo, hi))
        lower = sum(n*a for n, a, b in intervals)
        upper = sum(n*b for n, a, b in intervals)
        require(lower <= weight <= upper and (weight-lower) % k == 0, "bin row count")
        for n, a, b in intervals:
            bounds.append((n, max(a, b-(upper-weight)), min(b, a+(weight-lower))))
    return bounds


def geometry(p, k, bounds):
    """X is integral, 1..65535, and constant for an entire run.

    Check the common divisor and both edges. For <=2 distinct fixed lengths
    solve the bounded integer equation exactly. General histograms have lost
    the individual lengths and X values, so report only necessary checks.
    """
    rows, groups = p["rows"], p["groups"]
    slack = min(groups-rows, MAX_X*rows-groups)
    shortest = min(a for _, a, _ in bounds)
    require(slack == 0 or slack >= shortest, "out-of-range or impossible group count")
    divisor = 0
    fixed = Counter()
    for n, a, b in bounds:
        divisor = gcd(divisor, a)
        if a != b:
            divisor = gcd(divisor, k)
        else:
            fixed[a] += n
    require(groups % divisor == 0, "X changes inside a run")
    if sum(fixed.values()) == sum(p["runs"]) and len(fixed) == 2:
        (a, na), (b, nb) = sorted(fixed.items())
        a, b, target = a//divisor, b//divisor, slack//divisor
        # a*x + b*y = target, 0 <= x,y <= count*(MAX_X-1).
        low = max(0, -((nb*(MAX_X-1)*b-target)//a))
        high = min(na*(MAX_X-1), target//a)
        first = low + (target*pow(a, -1, b)-low) % b
        require(first <= high, "no integral X assignment")
    # An extent edge needs two adjacent runs in this family with different
    # X. Each run away from the nearer extreme can witness at most two.
    return min(sum(p["runs"])-1, 2*(slack//shortest))


def check_profile(pair, p):
    width, k, params = PILOT[pair]
    bounds = lengths(p, k)
    runs = sum(p["runs"])
    rows, changed = p["rows"], p["changed"]
    require(p["attempts"] == rows*params, "incomplete root attempts")
    # Every first row can issue all setters. Subsequent same-generation
    # rows have identical physical arguments except for the MS word slice.
    require(changed <= rows-runs and changed <= p["setters"] <= params*runs+changed,
            "inconsistent MS changes or setters")
    tails = [sum(col) for col in zip(*p["tails"])]
    full, rest = divmod(rows-sum(j*n for j, n in enumerate(tails)), k)
    require(rest == 0 and p["singles"] == tails[1], "single or full tail")
    expected = [tails[s] if s < k else full if s == k else 0 for s in (2, 3, 4)]
    require(p["packets"] == expected and rows == tails[1] + sum(
        s*n for s, n in enumerate(expected, 2)), "packet sizes")
    require(p["words"] == sum(expected)*k*width, "padded packet DWORDs")
    return geometry(p, k, bounds)


def check_window(s, profiles):
    require(len(profiles) == s["profiles"], "missing family")
    require(sum(p["rows"] for p in profiles.values()) == s["accepted"]
            and sum(p["groups"] for p in profiles.values()) == s["groups"],
            "profile totals")
    discarded = dict(zip(REASONS, s["discarded"]))
    ended = dict(zip(REASONS, s["ended"]))
    runs = sum(sum(p["runs"]) for p in profiles.values())
    require(s["calls"] == s["accepted"]+sum(discarded.values())
            and runs == sum(ended.values()), "direct calls or run boundaries")
    require(all(not discarded[r] or r in REFUSALS for r in REASONS),
            "impossible refusal reason")
    require(all(ended[r] <= discarded[r] for r in REFUSED_ONLY)
            and ended["indirect"] <= s["indirect_ops"] and ended["other"] <= s["other_ops"],
            "missing boundary command")
    # A gap requires a successor. At least one terminal cut must remain
    # overall, and at least one run per family cannot precede a same-pair gap.
    def excess(reason):
        return max(0, ended[reason]-discarded[reason])

    args = ended["view"]+ended["constants"]+ended["table"]
    same = args+ended["extent"]+excess("hazard")+excess("layout")
    require(same <= runs-len(profiles)
            and same+ended["preparation"]+excess("identity") <= max(0, runs-1),
            "missing terminal boundary")
    require(args <= sum(p["setters"]-p["changed"] for p in profiles.values()),
            "missing changed argument setter")
    require(ended["extent"] <= sum(check_profile(pair, p) for pair, p in profiles.items()),
            "too many extent changes")


def ratio(n, d):
    return n/d if d else None


def combine(profiles, pair):
    width, k, params = PILOT[pair]
    p = {field: sum(row[field] for row in profiles)
         for field in ("rows", "groups", "attempts", "setters", "changed", "singles", "words")}
    p["longest"] = max((row["longest"] for row in profiles), default=0)
    for field in ("runs", "weighted", "packets"):
        p[field] = [sum(row[field][i] for row in profiles) for i in range(ARRAYS[field])]
    p["tails"] = [[sum(row["tails"][i][j] for row in profiles) for j in range(4)]
                  for i in range(10)]
    count, packets, rows = sum(p["runs"]), sum(p["packets"]), p["rows"]
    commands = packets+p["singles"]
    return dict(p, width=width, capacity=k, parameters=params, run_count=count,
                singleton_runs=p["runs"][0], tail_singles=p["singles"]-p["runs"][0],
                packet_rows=rows-p["singles"], unused_packet_rows=k*packets-rows+p["singles"],
                hypothetical_commands=commands, hypothetical_fewer_direct_calls=rows-commands,
                runs_share=[ratio(v, count) for v in p["runs"]],
                rows_share=[ratio(v, rows) for v in p["weighted"]])


def analyze(lines, frames=None):
    windows = []
    last_time = ""
    for number, line in enumerate(lines, 1):
        if not any(marker in line for marker in MARKERS):
            continue
        try:
            stamp, kind, data = decode(line.removesuffix("\n").removesuffix("\r"))
            require(stamp >= last_time, "clock regression")
            last_time = stamp
            if kind == "census":
                if windows:
                    check_window(summary, profiles)
                require(data["end"] == 120*(len(windows)+1) and data["profiles"] <= len(PILOT),
                        "window sequence or family count")
                summary, profiles = data, {}
                windows.append(dict(data, utc=stamp, by_pair=profiles))
            else:
                require(windows and data.pop("end") == summary["end"], "misplaced run profile")
                pair = data.pop("ms")+"+"+data.pop("ps")
                require(pair in PILOT and pair not in profiles and len(profiles) < summary["profiles"],
                        "unknown, duplicate or excess family")
                profiles[pair] = data
        except ValueError as error:
            raise ValueError(f"line {number}: {error}") from error
    require(windows, "no mesh census reports")
    check_window(summary, profiles)
    if frames is not None:
        require(unsigned(frames) and frames//120 == len(windows), "frame count mismatch")
    totals = {field: sum(s[field] for s in windows)
              for field in ("calls", "accepted", "other_ops", "indirect_ops", "groups")}
    for field in ("discarded", "ended"):
        totals[field] = {r: sum(s[field][i] for s in windows) for i, r in enumerate(REASONS)}
    families = {pair: combine([s["by_pair"][pair] for s in windows if pair in s["by_pair"]], pair)
                for pair in PILOT}
    for field in ("attempts", "setters", "changed", "run_count", "singles", "words",
                  "packet_rows", "hypothetical_commands", "hypothetical_fewer_direct_calls"):
        totals[field] = sum(p[field] for p in families.values())
    return dict(scored=False, grouped_execution=False, end=summary["end"], frames=frames,
                unreported_ticks=None if frames is None else frames-summary["end"],
                reasons=REASONS, bin_min=list(LOWER), packet_sizes=[2, 3, 4],
                totals=totals, by_pair=families, windows=windows, limitations=[
                    "Completed thin chunks per 120 ticks, including startup. A missing final "
                    "window is undetectable without an independent tick count.",
                    "Indirect commands and other opcodes have unknown mesh payloads.",
                    "Histogram consistency and necessary X bounds only. Individual extents, "
                    "row order and the contents behind matching handles are unavailable.",
                    "No proof of resource lifetime, aliasing safety, ordering or equivalent output.",
                    "Packets are hypothetical. No device grouping, timing or gameplay savings measured.",
                ])


def audit(path, frames=None):
    path = Path(path)
    require(path.is_file() and not path.is_symlink() and 0 < path.stat().st_size <= 512 << 20,
            "missing or oversized launcher log")
    digest = sha256()
    markers = tuple(marker.encode("ascii") for marker in MARKERS)

    def lines(stream):
        for line in stream:
            digest.update(line)
            if any(marker in line for marker in markers):
                yield line.decode("ascii")
            else:
                yield ""

    with path.open("rb") as stream:
        report = analyze(lines(stream), frames)
    return dict(report, log_sha256=digest.hexdigest())


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("log", type=Path)
    ap.add_argument("--frames", type=int)
    ap.add_argument("--out", type=Path)
    args = ap.parse_args()
    try:
        data = json.dumps(audit(args.log, args.frames), indent=2, allow_nan=False)
        if args.out:
            with args.out.open("x", encoding="utf-8") as out:
                print(data, file=out)
        else:
            print(data)
    except (ValueError, OSError) as error:
        ap.error(str(error))


if __name__ == "__main__":
    main()
