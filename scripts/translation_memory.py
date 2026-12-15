"""Sample one Windows Puffin process without changing its arguments or settings."""

import argparse
import csv
import ctypes as c
from ctypes import wintypes as w
from datetime import datetime, timezone
import os
from pathlib import Path
import shutil
import sys
import time


class ProcessEntry(c.Structure):
    _fields_ = [
        ("size", w.DWORD), ("usage", w.DWORD), ("pid", w.DWORD),
        ("heap", c.c_size_t), ("module", w.DWORD), ("threads", w.DWORD),
        ("parent", w.DWORD), ("priority", w.LONG), ("flags", w.DWORD),
        ("name", c.c_wchar * 260),
    ]


class ProcessMemory(c.Structure):
    _fields_ = [("size", w.DWORD), ("faults", w.DWORD)] + [
        (key, c.c_size_t) for key in (
            "peak_set", "working_set", "peak_paged", "paged", "peak_nonpaged",
            "nonpaged", "pagefile", "peak_pagefile", "private",
        )
    ]


class Performance(c.Structure):
    _fields_ = [("size", w.DWORD)] + [
        (key, c.c_size_t) for key in (
            "committed", "limit", "peak", "total", "available", "cache",
            "kernel", "paged", "nonpaged", "page_size",
        )
    ] + [("handles", w.DWORD), ("processes", w.DWORD), ("threads", w.DWORD)]


def api(lib, name, result, *args):
    fn = getattr(lib, name)
    fn.restype, fn.argtypes = result, args
    return fn


class Windows:
    def __init__(self):
        kernel = c.WinDLL("kernel32", use_last_error=True)
        psapi = c.WinDLL("psapi", use_last_error=True)
        self.snapshot = api(kernel, "CreateToolhelp32Snapshot", w.HANDLE, w.DWORD, w.DWORD)
        self.first = api(kernel, "Process32FirstW", w.BOOL, w.HANDLE, c.POINTER(ProcessEntry))
        self.next = api(kernel, "Process32NextW", w.BOOL, w.HANDLE, c.POINTER(ProcessEntry))
        self.open = api(kernel, "OpenProcess", w.HANDLE, w.DWORD, w.BOOL, w.DWORD)
        self.close = api(kernel, "CloseHandle", w.BOOL, w.HANDLE)
        self.path = api(kernel, "QueryFullProcessImageNameW", w.BOOL,
                        w.HANDLE, w.DWORD, w.LPWSTR, c.POINTER(w.DWORD))
        self.wait = api(kernel, "WaitForSingleObject", w.DWORD, w.HANDLE, w.DWORD)
        self.memory = api(psapi, "GetProcessMemoryInfo", w.BOOL,
                          w.HANDLE, c.POINTER(ProcessMemory), w.DWORD)
        self.system = api(psapi, "GetPerformanceInfo", w.BOOL, c.POINTER(Performance), w.DWORD)

    def find(self, exe):
        # Only request query and synchronization rights on matching names.
        snapshot = self.snapshot(2, 0)  # TH32CS_SNAPPROCESS
        if snapshot == w.HANDLE(-1).value:
            raise c.WinError(c.get_last_error())
        try:
            p = ProcessEntry(size=c.sizeof(ProcessEntry))
            ok = self.first(snapshot, c.byref(p))
            while ok:
                if p.name.casefold() == exe.name.casefold():
                    proc = self.open(0x1000 | 0x100000, False, p.pid)
                    if proc:
                        path = c.create_unicode_buffer(32768)
                        n = w.DWORD(len(path))
                        if self.path(proc, 0, path, c.byref(n)) and Path(path.value) == exe:
                            return proc, p.pid
                        self.close(proc)
                ok = self.next(snapshot, c.byref(p))
        finally:
            self.close(snapshot)
        return None

    def sample(self, proc, pid):
        p = ProcessMemory(size=c.sizeof(ProcessMemory))
        s = Performance(size=c.sizeof(Performance))
        if not self.memory(proc, c.byref(p), p.size) or not self.system(c.byref(s), s.size):
            raise c.WinError(c.get_last_error())
        return {
            "utc": datetime.now(timezone.utc).isoformat(timespec="milliseconds"),
            "pid": pid,
            "private_mib": p.private >> 20,
            "working_set_mib": p.working_set >> 20,
            "peak_working_set_mib": p.peak_set >> 20,
            "available_ram_mib": s.available * s.page_size >> 20,
            "free_commit_mib": (s.limit - s.committed) * s.page_size >> 20,
            "commit_limit_mib": s.limit * s.page_size >> 20,
        }


def storage_sample(root):
    """System drive only. Preserve an empty field when a value is unavailable."""
    row = {"system_free_bytes": None, "system_pagefile_bytes": None}
    try:
        row["system_free_bytes"] = shutil.disk_usage(root).free
    except OSError:
        pass
    try:
        row["system_pagefile_bytes"] = (root / "pagefile.sys").stat().st_size
    except OSError:
        pass
    return row


def record(exe, directory, timeout, system_root=None):
    win = Windows()
    end = time.monotonic() + timeout
    while not (found := win.find(exe)):
        if time.monotonic() >= end:
            raise TimeoutError(f"No process found for {exe}")
        time.sleep(1)
    proc, pid = found
    try:
        directory.mkdir(parents=True, exist_ok=True)
        stamp = datetime.now(timezone.utc).strftime("%Y%m%d-%H%M%S")
        path = directory / f"memory-{stamp}-{pid}.csv"
        print(f"Sampling {exe} once per second\n{path}", flush=True)
        with path.open("x", newline="", encoding="utf-8") as output:
            writer = None
            while True:
                try:
                    row = win.sample(proc, pid)
                except OSError:
                    if win.wait(proc, 0) == 0:
                        break
                    raise
                if system_root:
                    row.update(storage_sample(system_root))
                if writer is None:
                    writer = csv.DictWriter(output, fieldnames=row)
                    writer.writeheader()
                writer.writerow(row)
                output.flush()
                status = win.wait(proc, 1000)
                if status == 0:  # process exited
                    break
                if status != 258:  # WAIT_TIMEOUT
                    raise c.WinError(c.get_last_error())
        return path
    finally:
        win.close(proc)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path, help="exact path of the runtime to watch")
    parser.add_argument("--logs", type=Path)
    parser.add_argument("--storage", action="store_true",
                        help="include free space and pagefile.sys length on the Windows volume")
    parser.add_argument("--timeout", type=int, default=600, help="seconds to wait for the process")
    parser.add_argument("--min-seconds", type=int, default=0,
                        help="keep watching after shorter helper processes exit")
    args = parser.parse_args()
    if sys.platform != "win32":
        parser.error("Windows is required")
    exe = args.exe.resolve(strict=True)
    root = Path(os.environ["SystemRoot"]).anchor if args.storage else None
    if args.storage and not root:
        parser.error("Cannot identify the Windows volume")
    print(f"Waiting for {exe}", flush=True)
    end = time.monotonic() + args.timeout
    while True:
        path = record(exe, args.logs or exe.parent / "logs", max(0, end - time.monotonic()),
                      Path(root) if root else None)
        with path.open(encoding="utf-8", newline="") as stream:
            samples = sum(1 for _ in csv.DictReader(stream))
        if samples >= args.min_seconds or time.monotonic() >= end:
            break


if __name__ == "__main__":
    main()
