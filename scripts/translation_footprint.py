"""Audit independent Windows memory ledgers for an archived six-marker play."""

import argparse
import csv
import hashlib
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_route import measure, plays, timestamp
from translation_stats import complete_report
from translation_telemetry import samples, summarize


# The recorded hostmem line reports every pool with non-zero bytes, even
# when its MiB truncation is zero. Commas also occur inside pool names.
POOLS = {
    "streamed textures": "streamed", "texture objects": "textures",
    "fed graphics heap": "fed", "title memory copies": "copies",
    "geometry pieces": "geometry", "ray tracing": "rt", "bind scratch, tables": "bind",
    "frame generation": "fg", "sharpening": "sharpen", "ray reconstruction": "rr",
    "upload, staging": "upload", "read-backs": "readback", "diagnostics": "diagnostics",
    "alias pool, shared": "alias",
}
POOL = re.compile(r"(" + "|".join(map(re.escape, POOLS)) + r") (\d+)(?: \(kept mip textures (\d+)\))?(?:, |$)")
ACCOUNT = re.compile(
    r"on the card (\d+): (.*?); free in the layer's heaps there (\d+) "
    r"\(of it in the streamed textures' heaps (\d+)\); in the PC's memory (\d+): (.*?); "
    r"free in the layer's heaps there (\d+); the system's count: the card's own memory in use "
    r"(\d+) of a budget of \d+, the PC's shared with the card in use (\d+) of \d+; "
    r"on the card and in no pool \(.*?\): (-?\d+); the title's write-combined heap: "
    r"(\d+) of (\d+) handed out, its largest allocation \d+, committed for it (\d+) "
)
DETAILS = {
    "host buffer heap space": "heaps grows capacity_kib free_kib empty_kib largest_kib",
    "shader and mip caches": "containers source_mb translations translated_mb idle_reads_mb hits misses",
    "title memory copies": "slab_live_mb slab_kept_mb owned_mb taken_mb uploaded_mb",
}
CARD = "buffer_heaps buffer_grows buffer_capacity_kib buffer_free_kib buffer_empty_kib buffer_largest_kib"
BLOCK = 128 * 1024  # KiB in the archived 128 MiB heap policy
RESERVE = 2 * 32 * 1024  # the two 32 MiB chunks sought by heaps::needs_room


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def pools(text, total, free):
    found = {}
    at = 0
    kept = 0
    while at < len(text):
        row = POOL.match(text, at)
        require(row and row[1] not in found, "unknown or repeated pool")
        found[row[1]] = int(row[2])
        if row[1] == "streamed textures":
            require(row[3] is not None, "missing kept mip subset")
            kept = int(row[3])
            require(kept <= int(row[2]), "kept mip estimate exceeds streamed pool")
        else:
            require(row[3] is None, "misplaced kept mip subset")
        at = row.end()
    # All fields floor independently. The total includes the free space.
    carry = total - free - sum(found.values())
    require(0 <= carry <= len(found), "unreconciled pool totals")
    return {alias: found.get(name, 0) for name, alias in POOLS.items()}, kept, carry


def account(line):
    row = ACCOUNT.search(line)
    require(row, "missing host, DXGI or title heap fields")
    local, free, stream_free, pc, pc_free, dxgi, shared, residual, title, limit, committed = (
        int(row[i]) for i in (1, 3, 4, 5, 7, 8, 9, 10, 11, 12, 13))
    card, kept, carry = pools(row[2], local, free)
    system, _, pc_carry = pools(row[6], pc, pc_free)
    require(stream_free <= free and title <= limit and committed <= limit, "inconsistent subset")
    # The log truncates the signed difference toward zero after subtraction.
    gap = dxgi - local
    require(residual in {gap, gap - (gap > 0) + (gap < 0)}, "inconsistent DXGI local difference")
    return dict(dxgi_local=dxgi, dxgi_nonlocal=shared, local_difference=residual,
                nonlocal_difference=shared - pc, card_total=local, card_free=free,
                card_free_streamed=stream_free, card_free_other=free - stream_free,
                card_kept_subset=kept, card_floor_carry=carry, pc_total=pc, pc_free=pc_free,
                pc_floor_carry=pc_carry, title_wc_handed=title, title_wc_commit=committed,
                **{"card_" + k: v for k, v in card.items()}, **{"pc_" + k: v for k, v in system.items()})


def heap(row, uniform):
    n, grows, cap, free, empty, largest = (row[k] for k in DETAILS["host buffer heap space"].split())
    require(n <= grows and empty <= free <= cap and largest <= free and bool(largest) == bool(free)
            and bool(cap) == bool(n) and all(v % 64 == 0 for v in (cap, free, empty, largest)),
            "invalid heap snapshot")
    used = cap - free
    out = dict(heaps=n, grows=grows, capacity=cap / 1024, occupied=used / 1024, free=free / 1024,
               empty=empty / 1024, free_in_used=(free - empty) / 1024, largest=largest / 1024)
    if uniform:
        require(cap == n * BLOCK and empty % BLOCK == 0 and largest <= BLOCK
                and bool(empty) == (largest == BLOCK) and (n - empty // BLOCK) * 64 <= used
                and ((used > 0) == (cap > empty)),
                "expected uniform 128 MiB heaps")
        # An optimistic floor, ignoring individual lengths, alignment gaps,
        # immobility and lifetimes. Every nonempty heap stays pinned as-is.
        out["pinned_excess"] = ((free - empty) // BLOCK) * 128
        # One heap contains the largest hole. A possibly different heap
        # has at most mean occupancy, rounded down to the 64 KiB quantum.
        require(n >= 2, "sparse-pair analysis needs two or more heaps")
        # If p is the smallest occupancy, the next is at most
        # (used - p)/(n - 1). Their sum is nondecreasing in p.
        p = min(BLOCK - largest, used // n // 64 * 64)
        out["sparsest_occupied_upper"] = p / 1024
        out["two_sparsest_occupied_upper"] = (p + (used - p) // (n - 1) // 64 * 64) / 1024
        out["room_after_one_release"] = (free - BLOCK) / 1024
    return out


def counters(line, fields):
    values = complete_report(line, fields.split())
    require(values, "missing or repeated counter")
    return values


def details(group):
    require(group.keys() == {"upload", "shared", "readback", "shader and mip caches", "title memory copies"},
            "incomplete host memory report")
    cache = group["shader and mip caches"]
    copies = group["title memory copies"]
    owned, taken = copies["owned_mb"], copies["taken_mb"]
    require(taken <= owned and copies["slab_live_mb"] <= copies["slab_kept_mb"], "invalid copy subset")
    output = dict(cpu_source=cache["source_mb"], cpu_dxil=cache["translated_mb"],
                  cpu_idle_reads=cache["idle_reads_mb"], hits=cache["hits"], misses=cache["misses"],
                  cpu_cache_floor=cache["source_mb"] + cache["translated_mb"] + cache["idle_reads_mb"],
                  shadow_owned=owned, shadow_taken_subset=taken, shadow_other_owned=owned - taken,
                  shadow_uploaded=copies["uploaded_mb"], shadow_total_floor=owned + copies["uploaded_mb"],
                  slab_unused=copies["slab_kept_mb"] - copies["slab_live_mb"])
    for kind in ("upload", "shared", "readback"):
        output.update({kind + "_" + k: v for k, v in group[kind].items()})
    return output


def extract(lines, begin, end):
    reports, buffers = [], []
    group = None
    for line in lines:
        if "cardmem: card buffer heap space " in line:
            when = timestamp(line)
            require(when, "invalid card heap timestamp")
            if begin <= when < end:
                data = counters(line, CARD)
                buffers.append((when, heap({k[7:]: data[k] for k in CARD.split()}, True)))
        if "hostmem: " not in line:
            continue
        text = line.split("hostmem: ", 1)[1]
        when = timestamp(line)
        require(when, "invalid hostmem timestamp")
        if text.startswith("the layer's memory on the host device"):
            group = None
            if begin <= when < end:
                group = {}
                reports.append((when, account(text), group))
        elif group is not None:
            for kind, fields in DETAILS.items():
                if text.startswith(kind + " "):
                    require(0 <= (when - reports[-1][0]).total_seconds() < 1, "detached hostmem fields")
                    data = counters(text, fields)
                    if kind == "host buffer heap space":
                        name = data.get("kind")
                        require(name in ('"upload"', '"shared"', '"readback"'), "unrecognized PC heap")
                        kind = name[1:-1]
                        data = heap(data, kind == "upload")
                    require(kind not in group, "duplicate hostmem fields")
                    group[kind] = data
                    break
    for rows in (reports, buffers):
        require(len(rows) >= 2 and all(a[0] < b[0] for a, b in zip(rows, rows[1:])),
                "insufficient or unordered memory observations")
    return [(t, {**r, **details(g)}) for t, r, g in reports], buffers


def floor_model(rows, prefix, reserve_kib):
    """Fixed-capacity lower bound over sampled instants, allowing perfect repacking."""
    vals = lambda name: [row[prefix + name] for _, row in rows]
    used = [int(v * 1024) for v in vals("occupied")]
    best = (max(used) + reserve_kib + BLOCK - 1) // BLOCK
    knee = (best - 1) * BLOCK - reserve_kib
    grows = vals("grows")
    require(all(a <= b for a, b in zip(grows, grows[1:])), "decreasing cumulative creations")
    return dict(reserve_mib=reserve_kib / 1024, sampled_capacity_floor_mib=best * 128,
                peak_capacity_minus_floor_mib=max(vals("capacity")) - best * 128,
                lower_tier_max_occupied_mib=knee / 1024 if knee >= 0 else None,
                reduction_to_lower_tier_mib=(max(used) - knee) / 1024 if knee >= 0 else None,
                samples_above_lower_tier=sum(v > knee for v in used) if knee >= 0 else None,
                new_heaps_between_samples=grows[-1] - grows[0],
                samples_with_second_empty=sum(v >= 256 for v in vals("empty")))


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def read(root, offset, observations=False):
    require(not (root / "INVALID.txt").exists(), "operator invalidated this run")
    files = list(root.glob("memory-*.csv"))
    require(len(files) == 1, "expected exactly one process CSV")
    meta = json.loads((root / "run.json").read_text())
    require(meta["run"] == root.name and digest(root / "input.txt") == meta["script"]
            and meta["env"]["LARP_MEM_LOG"] == "1"
            and json.loads((root / "exit.json").read_text()) == {"status": 0, "marks": 6},
            "inconsistent or incomplete play")
    lines = (root / "launcher.log").read_text(encoding="utf-8-sig").splitlines()
    sessions = list(plays(lines))
    require(len(sessions) == 1, "expected one play")
    metrics = measure(sessions[0])
    require(metrics["Covered drops"] == metrics["Covered indirect skips"] == 0, "work lost on route")
    begin, end = (sessions[0].marks[i][0] for i in (0, -1))
    reports, buffers = extract(lines, begin, end)
    device, gpu = samples(root / "gpu.csv", offset)
    pid, process = samples(files[0])
    require(pid == (root / "pid").read_text().strip(), "different process")
    host_series = summarize(process, begin, end)
    gpu_series = summarize(gpu, begin, end)
    require(max(host_series["largest_gap_seconds"], gpu_series["largest_gap_seconds"]) < 2, "telemetry gap")
    inside = [(label, [(t, row) for t, row in series if begin <= t < end])
              for label, series in (("process", process), ("adapter", gpu))]
    for t, r in reports:
        for label, series in inside:
            near, data = min(series, key=lambda x: abs(x[0] - t))
            delay = (near - t).total_seconds()
            require(abs(delay) < 1, "no nearby in-route sample")
            r[label + "_offset_ms"] = round(1000 * delay, 3)
            if label == "process":
                r.update(private=data["private_mib"], working_set=data["working_set_mib"])
            else:
                r["adapter_used"] = data["device_used_mib"]
        # Non-atomic range comparisons, never components to add to the totals.
        r["pc_free_difference"] = r["pc_free"] - sum(r[k + "_free"] for k in ("upload", "readback", "shared"))
    reads = [r for _, r in reports]
    for k in ("hits", "misses"):
        require(all(a[k] <= b[k] for a, b in zip(reads, reads[1:])), "decreasing read counters")
    result = dict(run=root.name, kind=meta["kind"], build=meta["exe_sha256"], gpu_driver=device,
                  gpu_utc_offset_minutes=offset,
                  begin_utc=begin.isoformat() + "Z", end_utc=end.isoformat() + "Z",
                  input_hashes={name: digest(root / name) for name in
                                ("run.json", "launcher.log", "gpu.csv", files[0].name)},
                  process=host_series, adapter={k: gpu_series[k] for k in
                                               ("samples", "largest_gap_seconds", "device_used_mib")},
                  host_reports=summarize(reports, begin, end), card_buffer_reports=summarize(buffers, begin, end),
                  upload_model=floor_model(reports, "upload_", RESERVE),
                  card_buffer_model=floor_model(buffers, "", 0),
                  card_buffer_with_spare=floor_model(buffers, "", BLOCK),
                  mip_read_deltas={k: reads[-1][k] - reads[0][k] for k in ("hits", "misses")})
    if observations:
        for key, rows in (("host_rows", reports), ("card_buffer_rows", buffers)):
            result[key] = [dict(utc=t.isoformat() + "Z", **r) for t, r in rows]
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runs", nargs="+", type=Path)
    parser.add_argument("--gpu-utc-offset-minutes", required=True, type=int)
    parser.add_argument("--observations", action="store_true")
    args = parser.parse_args()
    try:
        output = [read(p, args.gpu_utc_offset_minutes, args.observations) for p in args.runs]
    except (ValueError, KeyError, OSError, csv.Error) as error:
        parser.error(str(error))
    print(json.dumps(dict(units="MiB unless counts, ratios or time",
                          scope="Independent sampled ledgers. No addition across views or native subtraction.",
                          runs=output), indent=2))


if __name__ == "__main__":
    main()
