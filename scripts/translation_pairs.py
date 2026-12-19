"""Audit and summarize counterbalanced Puffin runtime-switch comparisons."""

import argparse
from datetime import datetime
import hashlib
import json
from pathlib import Path
import re
from statistics import median
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_telemetry import analyze
from translation_stats import complete_report, summarize
from translation_programs import PROGRAMS, verify_programs


SWITCHES = ("COMPACT_PC_HEAPS", "TRIM_UPLOAD_SPARE", "HEAP_SHORT_GAPS", "HEAP_DENSE_BATCH",
            "HEAP_SCATTER", "REPLAY_TABLE_REUSE", "REPLAY_TABLE_DECODER", "SHARPEN_RCAS_TILE",
            "HEAP_DIRECT", "OBJECT_DIRECT", "TEX_BLOCK_MB", "HEAP_PACKED", "STAGING_REGIONS",
            "STREAM_CLOSE", *PROGRAMS)
OBSERVERS = ("CARD_TIMES", "SUBMIT_TIMINGS", "GPU_TIMING", "CAPTURE", "TABLE_REPLAY_CAPTURE",
             "REPLAY_CAPTURE", "THIN_TRACE_MS", "THIN_GAPS", "ALIAS_AUDIT", "FULLSCREEN_CAPTURE",
             "STREAM_TRACE", "ROOT_REPLAY_CAPTURE", "COPY_REPLAY_CAPTURE",
             "ROOT_PACKET_CAPTURE", "OBJECT_DELTAS", "FULLSCREEN_TWIN")


def workload(lines, start, end):
    """Frame-weight complete wall-clock windows, excluding both partial edges."""
    keys = ("frames", "draws", "dropped", "prep_us", "present_us", "thin_wait_us", "thin_inline_us",
            "thin_sleep_us", "pso_wait_us", "gpu_wait_us")
    previous = None
    totals = dict.fromkeys(keys, 0)
    windows = 0
    for line in lines:
        if "frame budget frames=" not in line:
            continue
        now = datetime.fromisoformat(line.split()[0].replace("Z", "+00:00"))
        if previous and now <= previous:
            raise ValueError("unordered frame budgets")
        if now > end:
            break
        if previous and previous >= start:
            row = complete_report(line, keys)
            if not row or not row["frames"] or row["dropped"] or (now - previous).total_seconds() >= 10:
                raise ValueError("invalid or missing frame budget")
            for key in keys:
                totals[key] += row[key]
            windows += 1
        previous = now
    else:
        raise ValueError("no frame budget after route")
    if not windows:
        raise ValueError("no complete frame budgets")
    n = totals["frames"]
    return dict(frames=n, windows=windows, draws_per_frame=round(totals["draws"] / n, 2),
                **{k[:-3] + "_ms": round(v / n / 1000, 5) for k, v in totals.items() if k.endswith("_us")})


def check_order(arms):
    if len(arms) < 4 or len(arms) % 4:
        raise ValueError("use complete four-run blocks")
    for i in range(0, len(arms), 4):
        if "".join(arms[i:i+4]) not in ("ABBA", "BAAB"):
            raise ValueError("expected ABBA or BAAB in each four-run block")


def paired(arms, values):
    """Return signed B minus A effects, one observation per process pair."""
    check_order(arms)
    if len(values) != len(arms):
        raise ValueError("missing observation")
    changes, ratios = [], []
    for i in range(0, len(arms), 2):
        a, b = values[i:i+2]
        if arms[i] == "B":
            a, b = b, a
        changes.append(b - a)
        if a:
            ratios.append(100 * (b / a - 1))
    return dict(delta=changes, median_delta=median(changes),
                median_percent=median(ratios) if len(ratios) == len(changes) else None)


def read(root, offset, treatment):
    if (root / "INVALID.txt").exists():
        raise ValueError("operator invalidated this run")
    meta = json.loads((root / "run.json").read_text())
    if meta["kind"] != "score" or json.loads((root / "exit.json").read_text()) != {"status": 0, "marks": 6}:
        raise ValueError("incomplete or instrumented session")
    env = dict(meta["env"])
    if any("LARP_" + key in env for key in OBSERVERS):
        raise ValueError("timing excludes captures and detailed profiling")
    if (env["LARP_FRAME_GENERATION"] != "off" or env["LARP_PRESENT_INTERVALS"] != "1"
            or env["LARP_WAIT_PIPELINES"] != "1" or env["LARP_QUAD_VARIANT_WAIT"] != "1"):
        raise ValueError("require real frames, pipeline waits and ordered intervals")
    if env.get("LARP_LATE_PIPELINES", "off") != "off" or "LARP_PIPELINE_TEST_DELAY_MS" in env:
        raise ValueError("timing requires every draw and the driver's own pipeline times")
    setting = env.pop("LARP_" + treatment, None)
    expected = {"REPLAY_TABLE_DECODER": "blocks", "TEX_BLOCK_MB": "64"}.get(treatment, "1")
    if setting not in (None, expected):
        raise ValueError(f"unexpected {treatment} value")
    for path in ("DATA_DIR", "INPUT_SCRIPT", "MNK_BINDINGS"):
        env.pop("LARP_" + path)
    report = analyze(root, offset)
    route = report["route"]
    if route["Covered drops"] or route["Covered indirect skips"]:
        raise ValueError("lost work in a covered window")
    lines = (root / "launcher.log").read_text(encoding="utf-8-sig", errors="replace").splitlines()
    verify_programs(lines, meta["env"], treatment)
    work = summarize(lines)
    for key in ("Render shader_misses", "Render made_without", "Render damaged", "Render refused",
                "Order or dependency violations", "Max missing pipelines/frame (window avg)"):
        if work.get(key) != 0:
            raise ValueError(f"{key} was {work.get(key)}")
    if not work.get("Queue manifest_skipped") or work.get("frame_generation") != "off":
        raise ValueError("missing warm manifest or frame generation active")
    if any(" ERROR " in s or re.search(r"present interval sequence .*?(dropped|indirect)=[1-9]", s) for s in lines):
        raise ValueError("runtime error or missing work outside route")
    first, *_, last = [s.split()[0] for s in lines if "input script: frame" in s and "stick r " in s]
    state = [s for s in lines if "switched denoiser" in s and s.split()[0] < last]
    if not state or state[-1].split()[0] > first or 'to="Ray Reconstruction"' not in state[-1]:
        raise ValueError("missing or changing ray reconstruction")
    windows = [json.loads(s) for s in (root / "monitor.jsonl").read_text().splitlines()]
    a, b = (datetime.fromisoformat(t.replace("Z", "+00:00")) for t in (first, last))
    states = [(datetime.fromisoformat(t), w) for t, w in windows]
    display = [w for t, w in states if t <= a][-1:] + [w for t, w in states if a < t <= b]
    if not display or any(len(w) != 1 or w[0][1:] != [0, 0, 3840, 2160, True] for w in display):
        raise ValueError("foreground 4K screen unconfirmed")
    host, gpu = (report["segments"]["Route"][k] for k in ("host", "gpu"))
    if max(host["largest_gap_seconds"], gpu["largest_gap_seconds"]) >= 2:
        raise ValueError("telemetry gap")
    if gpu["sw_thermal_slowdown_samples"] or gpu["hw_slowdown_samples"] or gpu["sw_power_cap_samples"]:
        raise ValueError("clock slowdown event")
    key = {k: meta[k] for k in ("exe_sha256", "shaders", "runtime", "script", "title", "data")}
    if hashlib.sha256((root / "input.txt").read_bytes()).hexdigest() != meta["script"]:
        raise ValueError("script digest mismatch")
    key.update(env=env, bindings=hashlib.sha256((root / "bindings.ini").read_bytes()).hexdigest(),
               device=report["gpu_driver"], command=meta["command"], gpm=(root / "gpm.csv").exists(),
               settings=[work[k] for k in ("DLSS input", "DLSS output", "frame_rate", "reflex")])
    fields = {"fps": route["Present FPS"], "p50_ms": route["Present p50 (ms)"],
              "p95_ms": route["Present p95 (ms)"], "p99_ms": route["Present p99 (ms)"],
              "hold1_fps": route["Hold 1 present FPS"], "hold2_fps": route["Hold 2 present FPS"],
              "private_mib": host["private_mib"]["mean"], "peak_private_mib": host["private_mib"]["max"],
              "resident_mib": host["working_set_mib"]["mean"], "device_mib": gpu["device_used_mib"]["mean"],
              "gpu_mhz": gpu["graphics_mhz"]["mean"], "power_w": gpu["power_w"]["mean"]}
    return key, dict(name=meta["run"], arm="B" if setting else "A", first=first, last=last,
                     intervals=route["Present intervals"], metrics=fields, workload=workload(lines, a, b))


def compare(paths, offset, treatment):
    key = None
    runs = []
    for path in paths:
        try:
            current, run = read(path, offset, treatment)
        except (KeyError, ValueError, OSError) as exc:
            raise ValueError(f"{path}: {exc}") from exc
        if key is not None and current != key:
            raise ValueError(f"{path}: conditions differ: {[k for k in current if current[k] != key[k]]}")
        if runs and run["first"] <= runs[-1]["last"]:
            raise ValueError("reused, unordered or overlapping recordings")
        key = current
        runs.append(run)
    arms = [r["arm"] for r in runs]
    check_order(arms)
    return dict(switch=treatment, build=key["exe_sha256"], script=key["script"], runs=runs,
                scope="Within-build paired effects only. Review workload, visuals and repeat variability separately.",
                effects={k: paired(arms, [r["metrics"][k] for r in runs]) for k in runs[0]["metrics"]})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("switch", choices=SWITCHES)
    parser.add_argument("runs", type=Path, nargs="+")
    parser.add_argument("--gpu-utc-offset-minutes", type=int, required=True)
    args = parser.parse_args()
    try:
        print(json.dumps(compare(args.runs, args.gpu_utc_offset_minutes, args.switch), indent=2))
    except ValueError as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
