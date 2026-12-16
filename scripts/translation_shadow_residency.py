"""Independently check a speculative shadow residency plan against a frozen ledger.

Selection uses only the seed. Supplied later histories are retrospective and
their union describes explored inputs. It cannot estimate memory or stalls.
"""
import argparse
from bisect import bisect_left
from collections import Counter, defaultdict
from hashlib import sha256
import json
from pathlib import Path
import re
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_history_audit as history
from translation_variants import HISTORY, digest, require

BAKE = {"c0a7fe77b1862e10", "0d1575a396dfe513", "b7cfd8dda91ebb6b", "280967ad158cee0b"}
CULL = ("DepthPyramid", "DownsampleMinDepth", "HiZ", "Hiz", "BatchCull", "CullMeshlets",
        "CulledMeshlet", "BatchCSCull", "BatchNoCull", "CullMaskPass")
RADIUS = 128


def culling(blob):
    prefix, marker, _ = blob.partition(b"_Wrapped")
    label = re.search(rb"[a-zA-Z0-9_:]{4,}\Z", prefix) if marker else None
    if not label:
        return False
    name = label.group().decode("ascii").rsplit(":", 1)[-1]
    value = re.sub("_[0-9a-fA-F]{8}$", "", name)
    return value == "CS_Visibility" or any(s in value for s in CULL)


def names(path):
    require(0 < history.plain(path) <= 16 << 20, "invalid history size")
    raw = path.read_bytes()
    keys = raw.decode("ascii").splitlines()
    require(len(keys) == len(set(keys)) and all(re.fullmatch("[0-9a-f]{32}", k) for k in keys),
            "duplicate or malformed history entry")
    return set(keys), sha256(raw).hexdigest()


def seed(cache, catalog):
    proof = history.ledger(cache)
    history.plain(catalog)
    require(digest(catalog) == history.PINS["catalog"], "untrusted state identities")
    with catalog.open(encoding="ascii") as stream:
        rows, footer = history.anticipation.catalog(iter(stream))
    graphics = {row.index: row for row in rows}
    folder = cache / "pipelines"
    (drawn, _), (masks, _) = (names(folder / key) for key in HISTORY[2:])
    labels = {}
    for data in history.streams.records(folder / HISTORY[1], b"VICPSHD1"):
        short = history.b3(data).hexdigest()[:16]
        require(data[:4] == b"DXBC" and short not in labels, "unidentified or ambiguous shader")
        labels[short] = culling(data)
    anchors, candidates = defaultdict(list), {}
    counts = Counter()
    for ordinal, data in enumerate(history.streams.records(folder / HISTORY[0], b"VICPSOS1")):
        history.streams.pair(data)
        split = 1 + 9 * data[0]
        stages = {k: f"{n:016x}" for k, n in struct.iter_unpack("<BQ", data[1:split])}
        require(len(stages) == data[0] and all(x in labels for x in stages.values()), "unknown stages")
        if not data[split]:
            require(ordinal not in graphics and stages.keys() == {5}, "invalid compute entry")
            counts["compute"] += 1
            continue
        require(stages.keys() in ({0}, {7}, {0, 1}, {1, 7}) and ordinal in graphics, "invalid graphics entry")
        row = graphics[ordinal]
        require(row.known == (row.key in drawn or row.key in masks or history.quad(row.key) in drawn),
                "inconsistent prior demand")
        targets = history.targets(data[split+1:])[8]
        if row.known:
            anchors[row.state].append(ordinal)
            counts["known"] += 1
        elif BAKE.intersection(stages.values()) or (1 in stages and labels[stages[1]]):
            counts["bake_or_cull"] += 1
        elif row.depth:
            counts["depth"] += 1
        elif targets:
            counts["other"] += 1
        else:
            candidates[row.key] = (row.state, ordinal)
            counts["speculative"] += 1
    require(footer == dict(records=sum(counts.values()), keys=len(graphics),
                           draws=len(drawn), masks=len(masks)) and len(candidates) == counts["speculative"]
            and sum(map(len, anchors.values())) == counts["known"] and history.ledger(cache) == proof,
            "inconsistent seed census")
    return candidates, anchors, dict(counts), proof


def plan(candidates, anchors):
    """Compare immediate numeric neighbors within the *same* graphics state."""
    require(all(list(values) == sorted(set(values)) for values in anchors.values()), "unordered anchors")
    result = {}
    for key, (state, pos) in candidates.items():
        values = anchors.get(state, ())
        i = bisect_left(values, pos)
        match = values[max(0, i-1):i+1]
        require(pos not in match, "speculative item is also a known anchor")
        result[key] = min((abs(k-pos) for k in match), default=None)
    return result


def far_keys(distances, radius):
    return {key for key, distance in distances.items() if distance is None or distance > radius}


def key_digest(keys):
    return history.b3("".join(k+"\n" for k in sorted(keys)).encode("ascii")).hexdigest()


def analyze(cache, catalog, retrospective):
    candidates, anchors, counts, proof = seed(cache, catalog)
    distances = plan(candidates, anchors)
    far = far_keys(distances, RADIUS)
    observed = set()
    files = []
    for path in retrospective:
        seen, identity = names(path)
        observed.update(seen)
        files.append(dict(sha256=identity, entries=len(seen), speculative=len(seen & candidates.keys()),
                          outside=len(seen & far)))
    sensitivity = {}
    for radius in (16, 32, 64, RADIUS, 256, 512):
        outside = far_keys(distances, radius)
        sensitivity[radius] = dict(near=len(candidates)-len(outside), far=len(outside),
                                   observed_outside=len(observed & outside))
    return dict(schema=1, score=False, seed=proof, catalog_sha256=digest(catalog), counts=counts,
                radius=RADIUS, far=len(far), far_keys_blake3=key_digest(far),
                missing_state=sum(d is None for d in distances.values()), sensitivity=sensitivity,
                retrospective=dict(histories=files, union=len(observed),
                                   speculative=len(observed & candidates.keys()), outside=len(observed & far)),
                scope="Seed-only candidate set before runtime guards. No RAM, stall, or held-out claim.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cache", type=Path)
    parser.add_argument("catalog", type=Path)
    parser.add_argument("--history", action="append", type=Path, default=[])
    parser.add_argument("--expected-far-blake3")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    report = analyze(args.cache, args.catalog, args.history)
    if args.expected_far_blake3 is not None:
        require(args.expected_far_blake3 == report["far_keys_blake3"], "Rust and Python selection disagree")
    result = json.dumps(report, sort_keys=True, indent=2) + "\n"
    if args.out:
        with args.out.open("x", encoding="ascii", newline="\n") as stream:
            stream.write(result)
        print(digest(args.out))
    else:
        print(result, end="")
