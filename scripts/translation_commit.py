"""Measure allocation commit once for a named, active PuffinLab test run on Windows."""

import argparse
from collections import Counter, defaultdict
import ctypes as c
from ctypes import wintypes as w
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import random
import secrets
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_memory import ProcessMemory, Windows, api


HOST = 1 << 40  # copystat::log_memory_map's heuristic, never proof of ownership
MAX_STEPS = 131072
SECONDS = 5
MEM_FREE = 0x10000
PAGE_WRITECOMBINE = 0x400
BACKING = ("private", "data_file", "image", "page_file", "physical", "direct")
SAMPLE_GROUPS = ("high/private_wc", "high/private")
SAMPLE_PAGES = 4096


class Region(c.Structure):
    """WIN32_MEMORY_REGION_INFORMATION for MemoryRegionInfo."""
    _fields_ = [
        ("base", c.c_void_p), ("protection", w.ULONG),
        *[(name, w.ULONG, 1) for name in BACKING], ("reserved", w.ULONG, 26),
        ("length", c.c_size_t), ("commit", c.c_size_t),
    ]

    def group(self):
        band = "high" if self.base >= HOST else "low" if self.base + self.length <= HOST else "cross"
        backing = "+".join(key for key in BACKING if getattr(self, key)) or "unknown"
        if self.protection & PAGE_WRITECOMBINE:
            backing += "_wc"
        return band + "/" + backing


class Basic(c.Structure):
    _fields_ = [
        ("base", c.c_void_p), ("allocation", c.c_void_p), ("initial", w.DWORD),
        ("partition", w.WORD), ("length", c.c_size_t), ("state", w.DWORD),
        ("protection", w.DWORD), ("kind", w.DWORD),
    ]


class SystemInfo(c.Structure):
    _fields_ = [
        ("oem", w.DWORD), ("page", w.DWORD), ("minimum", c.c_void_p),
        ("maximum", c.c_void_p), ("mask", c.c_size_t), ("processors", w.DWORD),
        ("kind", w.DWORD), ("granularity", w.DWORD), ("level", w.WORD), ("revision", w.WORD),
    ]


class Extended(ProcessMemory):
    _fields_ = [("private_ws", c.c_size_t), ("shared", c.c_uint64)]


class WorkingSetEntry(c.Structure):
    _fields_ = [("address", c.c_void_p), ("flags", c.c_size_t)]


def digest(path):
    sha = hashlib.sha256()
    with path.open("rb") as stream:
        while block := stream.read(1 << 20):
            sha.update(block)
    return sha.hexdigest()


def target(run):
    """Require a run directory, never accept a raw PID or search for processes."""
    if run.parent.name != "runs" or (run / "exit.json").exists():
        raise ValueError("expected an active test run under runs/")
    meta = json.loads((run / "run.json").read_text(encoding="utf-8"))
    pid = int((run / "pid").read_text(encoding="ascii"))
    launched = datetime.fromisoformat(meta["utc"])
    exe = Path(meta["command"][0])
    arm = meta["arm"]
    if (not 0 < pid <= 0xffffffff or launched.tzinfo is None or meta["run"] != run.name
            or meta["command"][1] != "run" or "--execute" not in meta["command"]
            or not arm or arm in (".", "..") or Path(arm).name != arm
            or Path(meta["env"]["LARP_DATA_DIR"]) != run / "data"
            or exe != run.parent.parent / arm / "puffin.exe"
            or exe.resolve(strict=True) != exe or digest(exe) != meta["exe_sha256"]):
        raise ValueError("invalid run identity or staged binary hash")
    return pid, launched.timestamp(), exe, meta["exe_sha256"]


def check_identity(path, created, exe, launched):
    # Run metadata is stamped just before hashing inputs and launching the test.
    if path != exe or not -1 <= created - launched <= 120:
        raise ValueError("process image or creation time does not match this run")


class Queries(Windows):
    def __init__(self):
        super().__init__()
        kernel = c.WinDLL("kernel32", use_last_error=True)
        memory = c.WinDLL("api-ms-win-core-memory-l1-1-4.dll", use_last_error=True)
        self.region = api(memory, "QueryVirtualMemoryInformation", w.BOOL, w.HANDLE,
                          c.c_void_p, c.c_int, c.POINTER(Region), c.c_size_t, c.POINTER(c.c_size_t))
        self.basic = api(kernel, "VirtualQueryEx", c.c_size_t, w.HANDLE, c.c_void_p,
                         c.POINTER(Basic), c.c_size_t)
        self.pages = api(kernel, "K32QueryWorkingSetEx", w.BOOL, w.HANDLE,
                         c.POINTER(WorkingSetEntry), w.DWORD)
        self.times = api(kernel, "GetProcessTimes", w.BOOL, w.HANDLE, *[c.POINTER(w.FILETIME)] * 4)
        self.info = SystemInfo()
        api(kernel, "GetSystemInfo", None, c.POINTER(SystemInfo))(c.byref(self.info))

    def identify(self, proc):
        path = c.create_unicode_buffer(32768)
        n = w.DWORD(len(path))
        times = [w.FILETIME() for _ in range(4)]
        if not self.path(proc, 0, path, c.byref(n)) or not self.times(proc, *map(c.byref, times)):
            raise c.WinError(c.get_last_error())
        ticks = (times[0].dwHighDateTime << 32) | times[0].dwLowDateTime
        return Path(path.value), (ticks - 116444736000000000) / 10000000

    def counters(self, proc):
        if self.wait(proc, 0) != 258:  # WAIT_TIMEOUT
            raise ValueError("test process exited or wait failed")
        unset = (1 << 64) - 1
        p = Extended(size=c.sizeof(Extended), private_ws=unset, shared=unset)
        if not self.memory(proc, c.byref(p), p.size):
            p = ProcessMemory(size=c.sizeof(ProcessMemory))
            if not self.memory(proc, c.byref(p), p.size):
                raise c.WinError(c.get_last_error())
        extra = p.size == c.sizeof(Extended) and isinstance(p, Extended)
        return {
            "utc": datetime.now(timezone.utc).isoformat(),
            "private_commit_bytes": p.private, "working_set_bytes": p.working_set,
            "private_working_set_bytes": p.private_ws if extra and p.private_ws != unset else None,
            "shared_commit_bytes": p.shared if extra and p.shared != unset else None,
        }

    def query(self, proc, at):
        # One call for a whole allocation, even if it has many differently protected pages.
        region, returned = Region(), c.c_size_t()
        if self.region(proc, at, 0, c.byref(region), c.sizeof(region), c.byref(returned)):
            if returned.value != c.sizeof(region):
                raise ValueError("invalid region length")
            return region, None
        # MemoryRegionInfo does not describe free ranges. Only use the fallback for
        # navigation. A mapped MEM_COMMIT run is not a private commit measurement.
        error = c.get_last_error()
        basic = Basic()
        if self.basic(proc, at, c.byref(basic), c.sizeof(basic)) != c.sizeof(basic):
            raise c.WinError(c.get_last_error())
        return basic, error

    def working_set(self, proc, addresses):
        entries = (WorkingSetEntry * len(addresses))()
        for row, addr in zip(entries, addresses):
            row.address = addr
        if not self.pages(proc, entries, c.sizeof(entries)):
            raise c.WinError(c.get_last_error())
        return [row.flags for row in entries]


def walk(query, limit, page, *, steps=MAX_STEPS, seconds=SECONDS, clock=time.perf_counter,
         sample_ranges=None):
    """Consume disjoint half-open intervals. Never infer charge in an unobserved range."""
    groups = defaultdict(Counter)
    sizes = defaultdict(Counter)
    errors = Counter()
    at = count = gaps = free = skipped = charge = 0
    started = clock()
    reason = "end"
    while at < limit:
        if count >= steps or clock() - started >= seconds:
            reason = "step_limit" if count >= steps else "time_limit"
            break
        count += 1
        try:
            item, error = query(at)
        except OSError as exc:
            reason = "query_failure"
            errors[str(getattr(exc, "winerror", None))] += 1
            break
        if ((item.base or 0) != at or not item.length or item.length % page
                or item.length > (1 << 64) - at):
            reason = "overlap_or_invalid_range"
            break
        if isinstance(item, Basic):
            if item.state == MEM_FREE:
                gaps += 1
                free += min(item.length, limit - at)
            else:
                skipped += min(item.length, limit - at)
                errors[str(error)] += 1
        else:
            if (at == 0 or item.commit > item.length or item.commit % page
                    or item.length > limit - at):
                reason = "invalid_allocation"
                break
            group = item.group()
            if sample_ranges is not None and group in SAMPLE_GROUPS:
                sample_ranges[group].append(item)
            charge += item.commit
            groups[group].update(allocations=1, virtual_bytes=item.length, commit_bytes=item.commit)
            sizes[group, item.length].update(allocations=1, commit_bytes=item.commit)
        at += item.length
    top = sorted(sizes.items(), key=lambda entry: -entry[1]["commit_bytes"])[:24]
    # The compact readback/shared experiment can move out of the top 24.
    # Keep both sizes visible, including explicit zeros in a complete walk.
    compact = {}
    for size in (8 << 20, 128 << 20):
        values = sizes.get(("high/private", size), Counter())
        compact[str(size)] = {"allocations": values["allocations"], "commit_bytes": values["commit_bytes"]}
    return {
        "complete": reason == "end" and not skipped,
        "stop": reason, "steps": count, "errors": dict(errors),
        "elapsed_ms": round((clock() - started) * 1000, 3),
        "limit_bytes": limit, "page_bytes": page, "free_ranges": gaps, "free_bytes": free,
        "skipped_virtual_bytes": skipped, "unvisited_virtual_bytes": max(0, limit - at),
        "region_commit_bytes": charge, "groups": dict(groups),
        "high_private_by_heap_size_bytes": compact,
        "largest_groups_by_commit": [
            {"group": group, "allocation_bytes": size, **totals}
            for (group, size), totals in top if totals["commit_bytes"]
        ],
    }


def select_pages(ranges, page, rng, count=SAMPLE_PAGES):
    """Uniform sample without replacement from concatenated virtual ranges."""
    total = sum(item.length for item in ranges) // page
    offsets = iter(sorted(rng.sample(range(total), min(count, total))))
    offset = next(offsets, total)
    start = 0
    selected = []
    for item in ranges:
        end = start + item.length // page
        while offset < end:
            selected.append((item.base + (offset - start) * page, item))
            offset = next(offsets, total)
        if offset == total:
            break
        start = end
    return total, selected


def wc_class(region):
    sizes = (4 << 20, 16 << 20, 32 << 20, 64 << 20, 128 << 20)
    return str(region.length) if region.length in sizes else "other"


def residency(sample_ranges, page, read, query, seed, clock=time.perf_counter):
    """Only query page metadata. Keep identifiers local and drop visibly changed regions."""
    rng = random.Random(seed)
    started = clock()
    result = {"seed": seed, "complete": True, "groups": {}}
    for group in SAMPLE_GROUPS:
        total, selected = select_pages(sample_ranges.get(group, ()), page, rng)
        row = {"virtual_pages": total, "sampled_pages": len(selected), "valid": 0,
               "valid_shareable": 0, "invalid": 0, "unverified": len(selected)}
        result["groups"][group] = row
        by_size = None
        if group == "high/private_wc":
            by_size = {}
            result["wc_by_allocation_bytes"] = by_size
            for region in sample_ranges.get(group, ()):
                bucket = by_size.setdefault(wc_class(region), dict.fromkeys(row, 0))
                bucket["virtual_pages"] += region.length // page
                bucket["commit_bytes"] = bucket.get("commit_bytes", 0) + region.commit
            for _, region in selected:
                bucket = by_size[wc_class(region)]
                bucket["sampled_pages"] += 1
                bucket["unverified"] += 1
        if not selected:
            continue
        try:
            if clock() - started >= 1:
                result.update(complete=False, stop="time_limit")
                break
            flags = read([address for address, _ in selected])
            last = None
            for (_, region), bits in zip(selected, flags, strict=True):
                if region is not last:
                    if clock() - started >= 1:
                        result.update(complete=False, stop="time_limit")
                        break
                    last = region
                    current, _ = query(region.base)
                    unchanged = (isinstance(current, Region) and current.base == region.base
                                 and current.length == region.length and current.commit == region.commit
                                 and current.protection == region.protection and current.group() == group)
                if not unchanged:
                    result.update(complete=False, stop="allocation_changed_or_unavailable")
                    continue
                # PSAPI_WORKING_SET_EX_BLOCK.Valid and .Shared. Ignore all other
                # bits when invalid, including any stale protection or share flags.
                totals = (row,) if by_size is None else (row, by_size[wc_class(region)])
                for target_row in totals:
                    target_row["unverified"] -= 1
                    if bits & 1:
                        target_row["valid"] += 1
                        target_row["valid_shareable"] += (bits >> 15) & 1
                    else:
                        target_row["invalid"] += 1
        except OSError as exc:
            result.update(complete=False, stop="query_failure", error=getattr(exc, "winerror", None))
            break
    result["elapsed_ms"] = round((clock() - started) * 1000, 3)
    return result


def profile(run, win, sample_wc=False):
    pid, launched, exe, sha = target(run)
    proc = win.open(0x0400 | 0x100000, False, pid)  # PROCESS_QUERY_INFORMATION | SYNCHRONIZE
    if not proc:
        raise c.WinError(c.get_last_error())
    try:
        check_identity(*win.identify(proc), exe, launched)
        before = win.counters(proc)

        def query(at):
            return win.query(proc, at)

        ranges = defaultdict(list) if sample_wc else None
        result = walk(query, win.info.maximum + 1, win.info.page, sample_ranges=ranges)
        if sample_wc and result["complete"]:
            result["wc_sample"] = residency(ranges, win.info.page, lambda addrs: win.working_set(proc, addrs),
                                             query, secrets.randbits(32))
        after = win.counters(proc)
    finally:
        win.close(proc)
    for sample in (before, after):
        sample["residual_bytes"] = sample["private_commit_bytes"] - result["region_commit_bytes"]
    return {
        "schema": 1, "exe_sha256": sha, "profiler_sha256": digest(Path(__file__)),
        "before": before, "after": after, **result,
        "private_drift_bytes": after["private_commit_bytes"] - before["private_commit_bytes"],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path, help="active runs/<name> directory with run.json and pid")
    parser.add_argument("--sample-wc", action="store_true",
                        help="sample high private virtual pages with and without write combining")
    args = parser.parse_args()
    if sys.platform != "win32" or c.sizeof(c.c_void_p) != 8:
        parser.error("requires 64-bit Windows Python")
    try:
        run = args.run.resolve(strict=True)
        result = profile(run, Queries(), args.sample_wc)
        name = datetime.now(timezone.utc).strftime("commit-%Y%m%dT%H%M%S%fZ.json")
        with (run / name).open("x", encoding="utf-8") as out:
            json.dump(result, out, indent=2, sort_keys=True)
            out.write("\n")
    except (ValueError, OSError, AttributeError, TypeError, KeyError, IndexError) as exc:
        # Keep local paths and run metadata out of logs, even on failure.
        parser.error(f"cannot profile this run ({type(exc).__name__}, "
                     f"Windows error {getattr(exc, 'winerror', None)})")
    sample = result.get("wc_sample", {})
    ok = result["complete"] and sample.get("complete", True)
    print(name, "complete" if ok else "partial", sample.get("stop", result["stop"]))
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
