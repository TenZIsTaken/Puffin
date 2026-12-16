"""Select the observed shader sources in two fixed private route profiles.

Run python -IB scripts/translation_observed_programs.py <lab> <output-directory>
with blake3 installed. The output is private. Only original shader identities
are selected. A reported pair does not identify its compiled variant or prove
the original pixel stage ran if a replacement was available.

Rank a reported event by the lower of the two reported times divided by the
corresponding window frame counts. Missing observations are censored, never
assigned zero. This is an engineering priority, not a throughput estimate.
Final-stage and query summaries overlap the events and are kept separate.
"""
import argparse
from collections import Counter
import hashlib
import json
import math
from pathlib import Path
import re
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_shader_inventory import inspect, require
from translation_wave_work import BUILD, REPLACEMENT, containers


PROFILES = {
    "stats01": (BUILD, "d60a617a40733ff368cdb580240ede0d2197b76a70d08c4a6a94339c480d3dee"),
    "warm02": ("c5a200bb2360-20261215213210",
               "9bcd3f096eb2955de413461b0721101a4ae1f70d0cd6d5010a7bd0b8357fad62"),
}
SEED_SHA256 = "e7556392d5ef314388fad77e2e75475a9a82b55d697adb670f226eb2e3721b22"
STAGES = {0: "pixel", 1: "vertex", 5: "compute", 13: "mesh"}
ID = r"([0-9a-f]{16})"
DRAW = re.compile(rf"draws: (mesh|vertex) {ID}(?: \+ pixel {ID})?(?: \[rt=([0-8]/[0-8])\])?")
FINAL = re.compile(rf"(pixel|vertex|mesh|compute) {ID}")


def metric(row, frames, rt=None):
    n = row["frames"]
    cost = row["ms_per_observed_frame"]
    require(type(n) is int and 0 < n <= frames, "bad observed frame count")
    require(type(cost) in (float, int) and math.isfinite(cost) and cost >= 0,
            "invalid observed cost")
    return dict(frames=n, ms_per_observed_frame=cost, ms_per_frame=cost * n / frames, rt=rt)


def select(reports):
    require(reports.keys() == PROFILES.keys(), "missing or extra profiles")
    profiles, sources, groups = {}, {}, {}

    def observe(key, stage, profile):
        source = sources.setdefault(key, dict(stage=stage, known_replacement=key == REPLACEMENT,
                                              observed={}))
        require(source["stage"] == stage, "inconsistent observed stage")
        return source["observed"].setdefault(profile, {})

    for name, (build, sha) in PROFILES.items():
        doc = reports[name]
        require(doc["build"] == build and doc["segment"] == "route", "wrong route profile")
        frames = doc["frames_in_windows"]
        require(type(frames) is int and 0 < frames <= doc["segment_frames"], "invalid windows")
        counters = doc["pipeline_counters"]
        profiles[name] = dict(build=build, sha256=sha, frames_in_windows=frames,
                              segment_frames=doc["segment_frames"],
                              counter_hz=counters["hz"] if counters else None)
        for label, row in doc["heaviest"].items():
            if m := DRAW.fullmatch(label):
                stage, first, pixel, rt = m.groups()
                ids = (first, pixel) if pixel else (first,)
                stages = (stage, "pixel") if pixel else (stage,)
            elif m := re.fullmatch(rf"compute {ID}", label):
                ids, stages, rt = (m[1],), ("compute",), None
            else:
                require(not label.startswith(("draws:", "compute ")), "unexpected event")
                continue
            group = groups.setdefault(ids, dict(ids=list(ids), stages=list(stages), profiles={},
                                                known_replacement=REPLACEMENT in ids))
            # Two RT variants could overlap in observed frames. Never silently
            # sum those counts or merge their timing into one pair.
            require(name not in group["profiles"], "ambiguous event variants")
            group["profiles"][name] = metric(row, frames, rt)
            for key, stage in zip(ids, stages):
                observe(key, stage, name).setdefault("events", []).append(list(ids))

        for label, row in doc["draws_by_last_stage"].items():
            m = FINAL.fullmatch(label)
            require(m and m[1] != "compute", "invalid final draw stage")
            observe(m[2], m[1], name)["last_stage"] = metric(row, frames)
        if counters:
            for label, row in counters["programs"].items():
                if m := FINAL.fullmatch(label):
                    observe(m[2], m[1], name)["counters"] = row
                else:
                    require(not label.startswith(tuple(s + " " for s in STAGES.values())),
                            "invalid counter stage")

    for event in groups.values():
        times = [v["ms_per_frame"] for v in event["profiles"].values()]
        event["matched"] = len(times) == len(PROFILES)
        event["balanced_ms_per_frame"] = min(times) if event["matched"] else None
    ranked = sorted(groups.values(), key=lambda e: (
        not e["matched"], -min(p["ms_per_frame"] for p in e["profiles"].values()), e["ids"]))
    return dict(schema="puffin-observed-programs-v1", profiles=profiles, sources=sources,
                stage_counts=dict(Counter(row["stage"] for row in sources.values())),
                events=ranked)


def verify_sources(selection, records, digest):
    require(records.keys() == selection["sources"].keys(), "incomplete source set")
    for key, data in records.items():
        full = digest(data).hexdigest()
        require(full[:16] == key, "wrong source digest")
        # Inspect the bounded DXBC part table, native stage records and DXIL
        # program type. Stage identity is independent of the profiler label.
        inspect(data)
        n, = struct.unpack_from("<I", data, 28)
        at = next(at for at in struct.unpack_from(f"<{n}I", data, 32)
                  if data[at:at + 4] == b"DXIL")
        program, = struct.unpack_from("<H", data, at + 10)
        source = selection["sources"][key]
        require(STAGES.get(program) == source["stage"], "wrong container stage")
        source.update(blake3=full, bytes=len(data))


def collect(lab):
    from blake3 import blake3

    reports = {}
    for name, (_, sha) in PROFILES.items():
        raw = (lab / "runs" / name / "profile.json").read_bytes()
        require(hashlib.sha256(raw).hexdigest() == sha, "unrecognized profile")
        reports[name] = json.loads(raw)
    result = select(reports)
    path = lab / "seed/cache/pipelines/created-shaders.bin"
    checksum = hashlib.sha256()
    with path.open("rb") as stream:
        while chunk := stream.read(1 << 20):
            checksum.update(chunk)
    require(checksum.hexdigest() == SEED_SHA256, "unrecognized shader seed")
    result["seed_sha256"] = SEED_SHA256
    records = containers(path, set(result["sources"]))
    verify_sources(result, records, blake3)
    return result


def write_selection(result, out):
    ids = "".join(key + "\n" for key in sorted(result["sources"])).encode("ascii")
    result["sources_sha256"] = hashlib.sha256(ids).hexdigest()
    summary = (json.dumps(result, indent=2, sort_keys=True, allow_nan=False) + "\n").encode()
    out.mkdir(parents=True, exist_ok=True)
    with (out / "selection.json").open("xb") as stream:
        stream.write(summary)
    with (out / "sources.txt").open("xb") as stream:
        stream.write(ids)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("lab", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    result = collect(args.lab)
    write_selection(result, args.out)
    print(result["stage_counts"], len(result["events"]), "events,",
          sum(e["matched"] for e in result["events"]), "matched")
