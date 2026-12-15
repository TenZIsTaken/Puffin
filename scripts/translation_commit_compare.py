"""Audit two completed unscored PuffinLab runs differing only in compact PC heaps."""

import argparse
import csv
from datetime import datetime
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_commit import digest


POLICY = "LARP_COMPACT_PC_HEAPS"
SIZE = 1 << 20
WC = "high/private_wc"
DEVICE = re.compile(r"in the PC's memory (\d+): .*?the card's own memory in use (\d+) of a budget"
                    r".*?the PC's shared with the card in use (\d+) of")
HEAP = re.compile(r'host buffer heap space kind="(upload|shared|readback)" heaps=(\d+) '
                  r'grows=(\d+) capacity_kib=(\d+) free_kib=(\d+) empty_kib=(\d+) largest_kib=(\d+)')


def require(ok, message):
    if not ok:
        raise ValueError(message)


def timestamp(value):
    stamp = datetime.fromisoformat(value.replace("Z", "+00:00"))
    require(stamp.tzinfo is not None, "missing timezone")
    return stamp


def audit(report):
    require(report["schema"] == 1 and report["complete"] and report["stop"] == "end"
            and not report["errors"] and not report["skipped_virtual_bytes"]
            and not report["unvisited_virtual_bytes"], "incomplete allocation walk")
    groups = report["groups"]
    regions = report["region_commit_bytes"]
    for row in groups.values():
        require(0 <= row["commit_bytes"] <= row["virtual_bytes"], "invalid allocation size")
    require(sum(row["commit_bytes"] for row in groups.values()) == regions, "charge mismatch")
    require(sum(row["virtual_bytes"] for row in groups.values()) + report["free_bytes"]
            == report["limit_bytes"], "virtual address coverage mismatch")
    before, after = report["before"], report["after"]
    require(after["private_commit_bytes"] - before["private_commit_bytes"]
            == report["private_drift_bytes"], "drift mismatch")
    for end in (before, after):
        require(end["private_commit_bytes"] - regions == end["residual_bytes"], "residual mismatch")
    compact = report["high_private_by_heap_size_bytes"]
    for size in (8, 128):
        row = compact[str(size * SIZE)]
        require(0 <= row["commit_bytes"] <= row["allocations"] * size * SIZE,
                "inconsistent high private reservation")
    require(sum(row["commit_bytes"] for row in compact.values()) <= groups["high/private"]["commit_bytes"],
            "high private reservation subtotal exceeds group")
    sample = report["wc_sample"]
    wc = sample["groups"][WC]
    breakdown = sample["wc_by_allocation_bytes"]
    require(wc["virtual_pages"] * report["page_bytes"] == groups[WC]["virtual_bytes"],
            "WC population mismatch")
    require(sum(row["commit_bytes"] for row in breakdown.values()) == groups[WC]["commit_bytes"],
            "WC charge partition mismatch")
    for row in [*sample["groups"].values(), *breakdown.values()]:
        require(row["sampled_pages"] == row["valid"] + row["invalid"] + row["unverified"]
                and 0 <= row["valid_shareable"] <= row["valid"] and row["invalid"] >= 0
                and row["unverified"] >= 0 and row["sampled_pages"] <= row["virtual_pages"],
                "inconsistent page counts")
    for field, value in wc.items():
        require(sum(row[field] for row in breakdown.values()) == value, "WC partition mismatch")
    require(not sample["complete"] or all(not row["unverified"] for row in sample["groups"].values()),
            "sample marked complete despite missing observations")


def nearest(log, start, end):
    markers, lines, reports = [], [], []
    for line in log:
        if "input script: frame" in line and "stick r " in line:
            markers.append(timestamp(line.split()[0]))
        if "hostmem:" not in line:
            continue
        if match := DEVICE.search(line):
            stamp = timestamp(line.split()[0])
            rows = dict(zip(("pc_pools", "dxgi_local", "dxgi_shared"), map(int, match.groups())))
            lines.append((stamp, rows))
        elif lines and (match := HEAP.search(line)):
            kind, *fields = match.groups()
            heaps, grows, capacity, free, empty, largest = map(int, fields)
            require(empty <= free <= capacity and largest <= free, "inconsistent heap report")
            lines[-1][1][kind + "_capacity"] = capacity / 1024
            reports.append((lines[-1][0], kind, (capacity - free) / 1024, capacity / 1024, heaps, grows))
    require(len(markers) == 6 and all(a < b for a, b in zip(markers, markers[1:]))
            and markers[0] <= start <= end < markers[1],
            "expected one walk within first right-stick segment")
    require(lines, "no device memory log")
    at, rows = min(lines, key=lambda x: abs(x[0] - start))
    require(len(rows) == 6, "incomplete nearest device memory log")
    route = {}
    for kind in ("readback", "shared", "upload"):
        samples = [r for r in reports if r[1] == kind and markers[0] <= r[0] < markers[-1]]
        require(samples, "missing device memory samples on route")
        route[kind] = dict(samples=len(samples), peak_occupied_mib=max(r[2] for r in samples),
                           peak_capacity_mib=max(r[3] for r in samples), peak_heaps=max(r[4] for r in samples),
                           grows_before_or_on_route=max(r[5] for r in samples))
    return (start - markers[0]).total_seconds(), (at - start).total_seconds(), rows, route


def recorded(run, compact):
    def load(path):
        return json.loads(path.read_text(encoding="utf-8"))

    end = load(run / "exit.json")
    require(end["status"] == 0 and end["marks"] == 6, "run did not finish cleanly")
    files = list(run.glob("commit-*.json"))
    require(len(files) == 1, "expected one allocation walk")
    report = load(files[0])
    audit(report)
    meta = load(run / "run.json")
    require(meta["run"] == run.name and report["exe_sha256"] == meta["exe_sha256"]
            and meta["script"] == digest(run / "input.txt"), "identity mismatch")
    env = {k: v.replace(str(run), "<run>") for k, v in meta["env"].items()}
    require(env.pop(POLICY, "0") == ("1" if compact else "0"), "wrong heap policy")
    with (run / "gpu.csv").open(encoding="utf-8-sig", newline="") as stream:
        devices = {(r["name"], r["driver_version"]) for r in csv.DictReader(stream, skipinitialspace=True)}
    require(len(devices) == 1, "expected one GPU and driver")
    identity = {k: meta[k] for k in ("arm", "kind", "command", "script", "data", "shaders",
                                     "runtime", "title", "exe_sha256")}
    identity.update(env=env, bindings=digest(run / "bindings.ini"), gpu=devices,
                    sampler=report["profiler_sha256"], gpm=(run / "gpm.csv").exists())
    before, after = report["before"], report["after"]
    with (run / "launcher.log").open(encoding="utf-8", errors="replace") as log:
        marker_s, device_s, mib, route = nearest(log, timestamp(before["utc"]), timestamp(after["utc"]))
    total = report["high_private_by_heap_size_bytes"]
    for size in (8, 128):
        mib[f"ordinary_high_private_{size}"] = total[str(size * SIZE)]["commit_bytes"] / SIZE
    mib.update(private_before=before["private_commit_bytes"] / SIZE,
               private_after=after["private_commit_bytes"] / SIZE,
               working_set_before=before["working_set_bytes"] / SIZE,
               residual_before=before["residual_bytes"] / SIZE,
               high_private=report["groups"]["high/private"]["commit_bytes"] / SIZE,
               high_private_wc=report["groups"][WC]["commit_bytes"] / SIZE,
               low_private=report["groups"]["low/private"]["commit_bytes"] / SIZE)
    sample = report["wc_sample"]
    details = dict(report_sha256=digest(files[0]), marker_offset_s=marker_s,
                   nearest_device_offset_s=device_s, page_sample_complete=sample["complete"],
                   page_groups=sample["groups"], sampled_route_heaps=route, mib=mib)
    return identity, details


def compare(control, compact):
    first, left = recorded(control, False)
    last, right = recorded(compact, True)
    require(first == last, "run inputs differ beyond the heap policy")
    return {"control": left, "compact": right, "exe_sha256": first["exe_sha256"],
            "sampler_sha256": first["sampler"],
            "compact_minus_control_mib": {k: right["mib"][k] - v for k, v in left["mib"].items()}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("compact", type=Path)
    args = parser.parse_args()
    try:
        result = compare(args.control.resolve(), args.compact.resolve())
    except (KeyError, TypeError, OSError, ValueError) as error:
        parser.error(str(error) if type(error) is ValueError else "missing or malformed run data")
    print(json.dumps(result, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
