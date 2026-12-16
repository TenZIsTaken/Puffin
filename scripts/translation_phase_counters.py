"""Read-only GPM diagnostics over isolated mask_walk --phase runs on Windows.

Device-wide counters are descriptive. The timing experiment runs separately.
No profiling, power or device setting is modified. Probes use only NVML getters.
"""
import argparse
from contextlib import ExitStack
import ctypes
from hashlib import sha256
import json
import math
from pathlib import Path
import re
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_gpm import METRICS

OPTIONAL = ("HOSTMEM_CACHE_HIT", "HOSTMEM_CACHE_MISS", "DRAM_CACHE_HIT", "DRAM_CACHE_MISS",
            "GR0_CTXSW_REQUESTS", "GR0_CTXSW_ACTIVE_PCT", "SM_CYCLES_ELAPSED",
            "SM_CYCLES_ACTIVE", "PCIE_TX", "PCIE_RX", "INTEGER_CYCLES_ACTIVE",
            "FP32_CYCLES_ACTIVE", "FP16_CYCLES_ACTIVE")
INTERVAL = 0.125
PHASE_WORDS = 4 * 32 * (2 * 4 + 256 * 32 * 4)
PERCENT = ("HOSTMEM_CACHE_HIT", "HOSTMEM_CACHE_MISS", "DRAM_CACHE_HIT",
           "DRAM_CACHE_MISS", "GR0_CTXSW_ACTIVE_PCT")


def check(ok, reason):
    if not ok:
        raise ValueError(reason)


def dump(path, obj):
    with path.open("x", encoding="ascii", newline="\n") as out:
        json.dump(obj, out, allow_nan=False, sort_keys=True, indent=2)
        out.write("\n")


def read(path):
    def unique(fields):
        obj = dict(fields)
        check(len(obj) == len(fields), "duplicate key")
        return obj
    return json.loads(path.read_text(encoding="ascii"), object_pairs_hook=unique,
                      parse_constant=lambda x: check(False, f"invalid constant {x}"))


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def string(data):
    return data.decode("utf8") if isinstance(data, bytes) else str(data)


def qpc_api(name):
    fn = getattr(ctypes.WinDLL("kernel32", use_last_error=True), name)
    fn.argtypes = [ctypes.POINTER(ctypes.c_longlong)]
    fn.restype = ctypes.c_int

    def read_tick():
        value = ctypes.c_longlong()
        if not fn(ctypes.byref(value)):
            raise ctypes.WinError(ctypes.get_last_error())
        return value.value
    return read_tick


def metrics(nv, a, b, names):
    request = nv.c_nvmlGpmMetricsGet_t()
    request.version = nv.NVML_GPM_METRICS_GET_VERSION
    request.sample1, request.sample2 = a, b
    request.numMetrics = len(names)
    for i, key in enumerate(names):
        request.metrics[i].metricId = getattr(nv, "NVML_GPM_METRIC_" + key)
    try:
        nv.nvmlGpmMetricsGet(request)
    except nv.NVMLError as error:
        return {key: dict(status=f"call:{error.value}") for key in names}
    result = {}
    for key, row in zip(names, request.metrics):
        if row.nvmlReturn != nv.NVML_SUCCESS:
            result[key] = dict(status=f"metric:{row.nvmlReturn}")
        elif not math.isfinite(row.value):
            result[key] = dict(status="nonfinite")
        else:
            result[key] = dict(status="ok", value=row.value, unit=string(row.metricInfo.unit or b""))
    return result


def sampler(stack, index, optional, energy):
    import pynvml as nv

    nv.nvmlInit()
    stack.callback(nv.nvmlShutdown)
    device = nv.nvmlDeviceGetHandleByIndex(index)
    check(nv.nvmlGpmQueryDeviceSupport(device).isSupportedDevice, "device lacks GPM")
    pci = nv.nvmlDeviceGetPciInfo(device)
    matches = sum(nv.nvmlDeviceGetPciInfo(nv.nvmlDeviceGetHandleByIndex(i)).pciDeviceId
                  == pci.pciDeviceId for i in range(nv.nvmlDeviceGetCount()))
    check(matches == 1, "ambiguous GPU identity")
    tick = qpc_api("QueryPerformanceCounter")
    hz = qpc_api("QueryPerformanceFrequency")()
    meta = dict(index=index, device=string(nv.nvmlDeviceGetName(device)),
                adapter=f"{pci.pciDeviceId & 65535:04x}:{pci.pciDeviceId >> 16:04x}",
                driver=string(nv.nvmlSystemGetDriverVersion()), nvml=string(nv.nvmlSystemGetNVMLVersion()),
                qpc_hz=hz, period_s=INTERVAL, optional=list(optional), energy=energy)
    pool = []
    for _ in range(2):
        pool.append(nv.nvmlGpmSampleAlloc())
        stack.callback(nv.nvmlGpmSampleFree, pool[-1])
    samples = []
    enabled = set(optional)
    trace = dict(meta=meta, samples=samples)

    def collect():
        nonlocal energy
        a, b = pool
        start = tick()
        nv.nvmlGpmSampleGet(device, b)
        end = tick()
        row = dict(start=start, end=end)
        if energy:
            e0 = tick()
            try:
                mj = nv.nvmlDeviceGetTotalEnergyConsumption(device)
                row["energy"] = dict(start=e0, end=tick(), mj=mj)
            except nv.NVMLError as exc:
                energy = False
                row["energy_error"] = exc.value
        row["power_mw"] = nv.nvmlDeviceGetPowerUsage(device)
        row["clock_mhz"] = nv.nvmlDeviceGetClockInfo(device, nv.NVML_CLOCK_GRAPHICS)
        row["observed"] = tick()
        if samples:
            row["required"] = metrics(nv, a, b, METRICS)
            check(all(r["status"] == "ok" for r in row["required"].values()),
                  f"required counter unavailable {row['required']}")
            # Isolate unsupported extensions and never retry a rejected counter.
            row["extra"] = {}
            for key in optional:
                if key in enabled:
                    if hasattr(nv, "NVML_GPM_METRIC_" + key):
                        data = metrics(nv, a, b, [key])[key]
                    else:
                        data = {"status": "missing"}
                    row["extra"][key] = data
                    if data["status"] != "ok":
                        enabled.remove(key)
        samples.append(row)
        pool.reverse()

    return trace, collect


def probe(output, index):
    with ExitStack() as stack:
        trace, collect = sampler(stack, index, OPTIONAL, True)
        for i in range(3):
            if i:
                time.sleep(INTERVAL)
            collect()
        dump(output, trace)
        print(json.dumps(trace["meta"]))
        print({key: data.get("unit") or data["status"] for key, data in
               trace["samples"][1]["extra"].items()})
        print("energy available", all("energy" in row for row in trace["samples"]))


def capture(root, arm, exe, expected, probe_file, index):
    check(exe.is_file() and digest(exe) == expected, "wrong phase executable")
    baseline = read(probe_file)
    rows = baseline["samples"]
    check(len(rows) == 3 and baseline["meta"]["optional"] == list(OPTIONAL), "bad probe")
    available = [name for name in OPTIONAL if all(
        row["extra"].get(name, {}).get("status") == "ok" for row in rows[1:])]
    energy = all("energy" in row for row in rows)
    root.mkdir()
    with ExitStack() as stack:
        trace, collect = sampler(stack, index, available, energy)
        check(trace["meta"] == {**baseline["meta"], "optional": available, "energy": energy},
              "probe changed or belongs to a different environment")
        log, err = root / "phase.log", root / "stderr.log"
        trace.update(arm=arm, exe_sha256=expected, probe_sha256=digest(probe_file))
        collect()
        time.sleep(INTERVAL)
        collect()
        with log.open("xb") as stream, err.open("xb") as errors:
            started = time.monotonic()
            # Guaranteed cleanup of this isolated child on sampler failure.
            with subprocess.Popen([str(exe), "--phase", arm], cwd=exe.parent, stdout=stream,
                                  stdin=subprocess.DEVNULL, stderr=errors,
                                  creationflags=subprocess.CREATE_NO_WINDOW) as process:
                try:
                    while process.poll() is None:
                        check(time.monotonic() - started < 90, "phase execution timed out")
                        time.sleep(INTERVAL)
                        collect()
                finally:
                    if process.poll() is None:
                        process.kill()
                    trace["exit"] = process.wait()
                    time.sleep(INTERVAL)
                    collect()
                    trace.update(log_sha256=digest(log), stderr_sha256=digest(err))
                    dump(root / "counters.json", trace)
    check(trace["exit"] == 0 and not err.stat().st_size and digest(exe) == expected,
          "failed phase or executable changed")
    print("counters_sha256", digest(root / "counters.json"))


def fields(line, header, names):
    cols = line.split(" ")
    if header:
        check(cols.pop(0) == header, "unexpected header")
    names = names.split()
    check(len(cols) == len(names), "wrong number of fields")
    result = {}
    for name, col in zip(names, cols):
        key, sep, value = col.partition("=")
        check(key == name and sep and value, "missing or out-of-order phase field")
        if key in ("which", "arm"):
            result[key] = value
        else:
            check(re.fullmatch(r"0|[1-9][0-9]{0,19}", value) and int(value) < 2**64,
                  "malformed or overflowing tick")
            result[key] = int(value)
    return result


def window(lines, arm, proof):
    """Intersect two endpoint-based QPC estimates and trim uncertainty at both ends."""
    hz, gpu = proof["qpc_hz"], proof["gpu_hz"]
    check(arm in ("A", "B", "C") and 8 <= len(lines) <= 131076 and min(hz, gpu) > 0,
          "missing or oversized phase or clock")
    check(lines[0] == f"phase_begin arm={arm} domain=1 slots=4 dispatches_per_list=32 "
          "groups=256 target_ms=2200", "different phase")
    calibrations = []
    for which, line in zip(("before", "after"), lines[1:3]):
        c = fields(line, "calibration", "which qpc_before gpu cpu qpc_after")
        check(c["which"] == which and 0 < c["qpc_before"] <= c["qpc_after"]
              and c["gpu"] and c["cpu"], "invalid calibration")
        # Returned CPU timestamp can precede the system call on a cached calibration.
        # Bound that distance explicitly instead of trusting the nominal QPC rate.
        bound = max(abs(c["qpc_before"] - c["cpu"]), abs(c["qpc_after"] - c["cpu"]))
        check(bound * 1000 <= 5 * hz, "stale or delayed calibration")
        calibrations.append((c, bound))
    first, last = (item[0] for item in calibrations)
    rows, ticks = [], 0
    for i, line in enumerate(lines[3:-1]):
        row = fields(line, "", "interval arm slot fence submit_qpc observed_qpc gpu_start gpu_end")
        check(row["interval"] == i and row["arm"] == arm and row["slot"] == i % 4
              and row["fence"] == proof["last_fence"] + i + 1, "wrong interval, arm, slot or fence")
        check(first["qpc_after"] <= row["submit_qpc"] <= row["observed_qpc"] <= last["qpc_before"]
              and first["gpu"] <= row["gpu_start"] < row["gpu_end"] <= last["gpu"],
              "interval outside calibrations")
        if rows:
            check(rows[-1]["submit_qpc"] <= row["submit_qpc"]
                  and rows[-1]["observed_qpc"] <= row["observed_qpc"]
                  and rows[-1]["gpu_end"] <= row["gpu_start"], "overlap or clock reversal")
        if i >= 4:
            check(rows[i-4]["observed_qpc"] <= row["submit_qpc"], "premature slot reuse")
        ticks += row["gpu_end"] - row["gpu_start"]
        rows.append(row)
    footer = fields(lines[-1], "", "phase_complete arm submits dispatches qpc_start qpc_end "
                    "gpu_start gpu_end gpu_busy verified_words")
    begin, end = rows[0]["gpu_start"], rows[-1]["gpu_end"]
    q0, q1 = rows[0]["submit_qpc"], rows[-1]["observed_qpc"]
    check(footer == dict(phase_complete=1, arm=arm, submits=len(rows), dispatches=32 * len(rows),
                         qpc_start=q0, qpc_end=q1, gpu_start=begin, gpu_end=end, gpu_busy=ticks,
                         verified_words=PHASE_WORDS), "disagreeing footer")
    # The ring stops feeding new work once retired intervals have reached the
    # target. Exactly three in-flight lists must then remain for the final drain.
    cutoff = ticks - sum(r["gpu_end"] - r["gpu_start"] for r in rows[-3:])
    prior = cutoff - (rows[-4]["gpu_end"] - rows[-4]["gpu_start"])
    check(prior * 1000 < gpu * 2200 <= cutoff * 1000, "wrong phase retirement boundary")
    offsets = [c["cpu"] * gpu - c["gpu"] * hz for c, _ in calibrations]
    drift = abs(offsets[0] - offsets[1])
    check(drift * 1000 <= 2 * hz * gpu, "clock calibration drift")
    # Use a full additional millisecond on top of measured uncertainty plus drift.
    guard = max(error for _, error in calibrations) + (drift + gpu - 1) // gpu + (hz+999) // 1000
    start = (begin * hz + max(offsets) + gpu - 1) // gpu + guard
    stop = (end * hz + min(offsets)) // gpu - guard
    check(q0 <= start < stop <= q1, "CPU and GPU spans disagree")
    for row in rows:
        check((row["submit_qpc"] - guard) * gpu <= row["gpu_start"] * hz + max(offsets)
              and (row["observed_qpc"] + guard) * gpu >= row["gpu_end"] * hz + min(offsets),
              "GPU timestamp contradicts submission")
    return dict(arm=arm, start=start, stop=stop, qpc_hz=hz, guard_ticks=guard,
                drift_ms=drift * 1000 / (hz * gpu), gpu_span_s=(end-begin)/gpu,
                timed_fraction=ticks/(end-begin), submits=len(rows), dispatches=32*len(rows),
                max_gap_ms=max((b["gpu_start"] - a["gpu_end"])*1000/gpu for a, b in zip(rows, rows[1:])))


def natural(x):
    return type(x) is int and x >= 0


def value_ok(x):
    return type(x) in (int, float) and math.isfinite(x) and x >= 0


def summarize(trace, phase):
    meta = trace["meta"]
    hz, start, stop = phase["qpc_hz"], phase["start"], phase["stop"]
    check(hz == meta["qpc_hz"] and meta["period_s"] == INTERVAL
          and trace["arm"] == phase["arm"], "incompatible phase clock or arm")
    rows = trace["samples"]
    check(len(rows) >= 3 and rows[0]["observed"] <= start and rows[-1]["start"] >= stop,
          "counter samples do not bracket phase")
    optional = set(meta["optional"])
    check(len(optional) == len(meta["optional"]) and optional <= set(OPTIONAL), "unknown optional metric")
    energy, units, inactive = meta["energy"], {}, {}
    use = []
    for i, row in enumerate(rows):
        check(all(natural(row[k]) for k in ("start", "end", "observed", "power_mw", "clock_mhz"))
              and 0 < row["start"] <= row["end"] <= row["observed"], "bad sample")
        if energy and "energy_error" in row:
            energy = False
        check(("energy" in row) == energy, "missing or unsolicited total energy")
        if energy:
            e = row["energy"]
            check(all(natural(e[k]) for k in ("start", "end", "mj"))
                  and row["end"] <= e["start"] <= e["end"] <= row["observed"]
                  and (not i or e["mj"] >= rows[i-1]["energy"]["mj"]), "invalid total energy")
        if not i:
            continue
        a = rows[i-1]
        check(a["observed"] < row["start"], "unordered counter sample")
        check(set(row["required"]) == set(METRICS) and set(row["extra"]) == optional,
              "counter set changed")
        for name, data in {**row["required"], **row["extra"]}.items():
            if data["status"] != "ok":
                check(name in optional and re.fullmatch(r"missing|nonfinite|(?:call|metric):[0-9]+",
                                                        data["status"]), "unavailable counter")
                optional.remove(name)
                inactive[name] = data["status"]
                continue
            value = data["value"]
            check(value_ok(value) and (name not in METRICS[:-2] + PERCENT or value <= 100),
                  "bad counter value")
            check(type(data["unit"]) is str and units.setdefault(name, data["unit"]) == data["unit"],
                  "counter units changed")
        # Use the outer bracket for membership, sample midpoints for weights.
        if a["start"] >= start and row["observed"] <= stop:
            weight = (row["start"] + row["end"] - a["start"] - a["end"]) / (2 * hz)
            check(0.09 <= weight <= 0.25 and row["observed"]-row["start"] <= hz/50
                  and a["observed"]-a["start"] <= hz/50, "sampler stall")
            use.append((i, weight))
    covered = sum(weight for _, weight in use)
    fraction = covered * hz / (stop - start)
    check(len(use) >= 10 and 0.8 <= fraction <= 1.0, "insufficient whole intervals")
    means = {}
    for name in (*METRICS, "power_mw", "clock_mhz"):
        def value(row):
            return row["required"][name]["value"] if name in METRICS else row[name]
        means[name] = sum(value(rows[i])*w for i, w in use) / covered
    clocks = [rows[i]["clock_mhz"] for i, _ in use]
    details = dict(first_interval_end_index=use[0][0], last_interval_end_index=use[-1][0],
                   clock_range_mhz=[min(clocks), max(clocks)], interval_count=len(use),
                   coverage=fraction, seconds=covered, weighted_means=means, units=units,
                   unavailable=inactive)
    if energy:
        first = rows[use[0][0]-1]["energy"]
        last = rows[use[-1][0]]["energy"]
        details.update(device_energy_delta_mj=last["mj"] - first["mj"],
                       energy_seconds_bounds=[(last["start"] - first["end"]) / hz,
                                              (last["end"] - first["start"]) / hz])
    # These are time-weighted interval percentages. They do not measure the
    # overall hit ratio, since the request counts for each interval are unknown.
    details["mean_interval_pct"] = {
        name: sum(rows[i]["extra"][name]["value"] * w for i, w in use) / covered
        for name in PERCENT if name in optional and units[name] == "%"
    }
    # Extension cycle and traffic counters may be cumulative. Keep the raw values.
    return details


def review(args):
    import translation_mask_timing as verifier

    root = args.review
    check(digest(root / "counters.json") == args.trace_sha256, "trace identity")
    t = read(root / "counters.json")
    log = root / "phase.log"
    err = root / "stderr.log"
    check(t["log_sha256"] == digest(log) and t["stderr_sha256"] == digest(err)
          and not err.stat().st_size and t["exit"] == 0 and t["arm"] == args.arm
          and t["exe_sha256"] == args.exe_sha256 and t["probe_sha256"] == digest(args.probe_file),
          "incomplete or foreign capture")
    m = t["meta"]
    baseline = read(args.probe_file)
    check(m["adapter"] == args.adapter and m["qpc_hz"] == args.qpc_hz
          and m["driver"] == args.driver and m["index"] == args.index, "foreign device or clock")
    check(m == {**baseline["meta"], "optional": [key for key in OPTIONAL if all(
        row["extra"].get(key, {}).get("status") == "ok" for row in baseline["samples"][1:])],
        "energy": all("energy" in row for row in baseline["samples"])}, "foreign probe")
    raw, sep, rest = log.read_bytes().partition(b"phase_begin ")
    check(sep and rest.endswith(b"\n"), "missing phase")
    proof = verifier.verify_preflight(raw, args.cpu.read_bytes(), cpu_sha256=args.cpu_sha256,
                                      core_sha256=args.core_sha256, gpu_hz=args.gpu_hz,
                                      qpc_hz=args.qpc_hz, adapter=args.adapter)
    phase = window((sep+rest).decode("ascii").splitlines(), args.arm, proof)
    return dict(scope="device-wide diagnostics", timing_score=False, device=m, phase=phase,
                trace_sha256=args.trace_sha256, counters=summarize(t, phase))


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    op = cli.add_mutually_exclusive_group(required=True)
    op.add_argument("--probe", type=Path)
    op.add_argument("--capture", type=Path)
    op.add_argument("--review", type=Path)
    cli.add_argument("--index", type=int, default=0)
    cli.add_argument("--arm", choices=("A", "B", "C"))
    for name in ("probe-file", "exe", "cpu"):
        cli.add_argument("--"+name, type=Path)
    for name in ("trace-sha256", "exe-sha256", "core-sha256", "cpu-sha256", "adapter", "driver"):
        cli.add_argument("--"+name)
    for name in ("qpc-hz", "gpu-hz"):
        cli.add_argument("--"+name, type=int)
    a = cli.parse_args()
    try:
        if a.probe:
            probe(a.probe, a.index)
            return
        check(a.exe_sha256 and a.probe_file and a.arm, "supply exe hash, probe file and arm")
        if a.capture:
            check(a.exe and a.exe.is_absolute(), "specify absolute executable path")
            capture(a.capture, a.arm, a.exe, a.exe_sha256, a.probe_file, a.index)
        else:
            check(all([a.trace_sha256, a.core_sha256, a.cpu_sha256, a.cpu, a.adapter, a.driver,
                       a.qpc_hz, a.gpu_hz]), "pin trace, cpu, core, adapter, driver and both clock rates")
            print(json.dumps(review(a), allow_nan=False, indent=2))
    except (KeyError, OSError, ValueError, TypeError, IndexError, ImportError) as exc:
        cli.error(str(exc))


if __name__ == "__main__":
    main()
