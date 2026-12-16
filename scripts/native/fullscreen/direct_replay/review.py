"""Authenticate a private fullscreen replay. Default audit does not launch a process."""
import argparse
import json
from pathlib import Path
import re
import statistics
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import proof
from proof import exact, need

EXE = "137fc5f819112df40a9e73039d719d0015e9d66af796258c70e1bceaae15b7e8"
# Regression sentinels from the sealed local DEFAULT A/D draws. These
# are not an independent title oracle. Physical runs require after.bin.
FIXTURE_IMAGES = {
    "legacy": "54dbcbc5d3f889161276e1f901cdf3a5a26fd88d7e87837f91c1e52f80f3dba6",
    "filmic": "421cacdb20d471a105807a9d0dd7a48d7918c077d9af670a74413d3ff0d5e5c6",
}
SCHEDULE = ("ABDC", "BCAD", "CDBA", "DACB", "DACB", "CDBA", "BCAD", "ABDC")


def uint(n, lo=0, hi=(1 << 64)-1):
    need(type(n) is int and lo <= n <= hi, "missing or out-of-range counter")
    return n


def executable(path):
    need(path is not None and path.is_absolute(), "private absolute executable path")
    proof.physical.regular(path.parent, directory=True)
    proof.physical.regular(path.parent / "D3D12", directory=True)
    proof.read(path, EXE, 32 << 20)
    proof.read(path.parent / "D3D12" / "D3D12Core.dll", proof.CORE, 128 << 20)


def memory(plan, usage, m):
    need(set(m) == {"default_input_union", "retired_staging", "one_target", "one_seed_or_readback",
                    "visible_views", "shadow_views", "view_stride", "sampler_stride", "rtv_stride",
                    "setup_qpc", "arms"}, "allocation scope")
    for key in set(m)-{"arms"}:
        uint(m[key], 1)
    need(m["visible_views"] == proof.HEAP and m["shadow_views"] == plan["slots"] + 5
         and m["one_target"] >= plan["bytes"] and m["one_seed_or_readback"] >= plan["bytes"]
         and len(m["arms"]) == 3, "diagnostic geometry or memory")
    live = 0
    for arm, row in zip(m["arms"], usage, strict=True):
        need(set(arm) == {"objects","input_bytes","default_inputs","descriptor_copies","copy_calls","publish_qpc"},
             "unexpected per-arm memory fields")
        for key in arm:
            uint(arm[key], 0 if key == "publish_qpc" else 1)
        need([arm[k] for k in ("objects","input_bytes","descriptor_copies","copy_calls")] == row
             and arm["default_inputs"] >= arm["input_bytes"] and arm["default_inputs"] <= m["default_input_union"],
             "publication or resource accounting")
        live += arm["default_inputs"]
    need(m["default_input_union"] <= live and sum(a["publish_qpc"] for a in m["arms"]) <= m["setup_qpc"],
         "inconsistent setup totals")


def times(raw):
    rate = uint(raw["gpu_hz"], 100000, 100000000000)
    freq = uint(raw["qpc_hz"], 100000)
    uint(raw["query_readback"], 64)
    rows = raw["blocks"]
    need(len(rows) == len(SCHEDULE), "incomplete timings")
    clocks = dict(cpu_record={}, gpu={})
    last_cpu = last_gpu = 0
    for number, (row, order) in enumerate(zip(rows, SCHEDULE, strict=True), 1):
        need(set(row) == {"order","fence","pre","submit","post","observations"} and row["order"] == order
             and uint(row["fence"]) == number and len(row["observations"]) == 4, "invalid block")
        a, g, c, b = (uint(n,1) for n in row["pre"])
        start, end = (uint(n,1) for n in row["submit"])
        x, h, d, y = (uint(n,1) for n in row["post"])
        need(last_cpu < a <= c <= b <= start < end <= x <= d <= y and last_gpu < g < h,
             "calibration or QPC order")
        # Include the two calibration call brackets, plus 10 us for
        # quantization. Reject impossible cross-clock span reports.
        span = (h-g)/rate
        need((x-b)/freq - .000010 <= span <= (y-a)/freq + .000010, "incoherent clocks")
        last_gpu = g
        for label, sample in zip(order, row["observations"], strict=True):
            need(len(sample) == 6 and sample[0] == label, "arm order")
            p, q, u, v, diff = (uint(n) for n in sample[1:])
            need(last_cpu <= p < q <= a and last_gpu < u < v < h and v-u >= 16 and diff == 0,
                 "unresolved, overlapping or mismatched timed draw")
            last_cpu, last_gpu = q, v
            clocks["cpu_record"].setdefault(label, []).append((q-p)*1e6/freq)
            clocks["gpu"].setdefault(label, []).append((v-u)*1e6/rate)
        last_cpu, last_gpu = y, h

    def summarize(clock):
        # Each block contributes one ratio per pair. No dropping extremes
        # or pooling repeated A and D timestamps into a single control.
        ratios = {}
        for left, right in ("AD","AB","CB","AC"):
            values = [a/b for a,b in zip(clock[left], clock[right], strict=True)]
            ratios[left+"_over_"+right] = dict(per_block=values, median=statistics.median(values))
        return dict(median_us={k: statistics.median(v) for k,v in clock.items()}, ratios=ratios)
    return {k: summarize(v) for k,v in clocks.items()}


def validate(meta, action, result):
    plan = meta["plan"]
    cpu, measure = action == "cpu", action == "measure"
    need(action in ("cpu","verify","measure") and not (measure and plan["fixture"]), "action or scope")
    expected = dict(plan, cpu=cpu, measure=measure)
    if not cpu:
        expected.update(vendor=4318, adapter=11269, control_targets=1, timing_targets=4 if measure else 0,
                        seed_different=0, corrupt_different=1, original_different=[0,0],
                        wrong_offset_seed_different=[0,0,0],
                        preflight=[[v,0] for v in "ABCD"], postflight=[[v,0] for v in "DCBA"])
    more = set() if cpu else {"qpc_hz","memory","output_sha256","changed_bytes"}
    if measure:
        more |= {"gpu_hz","query_readback","blocks"}
    need(set(result) == set(expected) | more and exact({k:result[k] for k in expected}, expected),
         "result does not agree with complete CPU plan or pre/post controls")
    if cpu:
        return None
    uint(result["qpc_hz"], 100000)
    memory(plan, meta["expected_usage"], result["memory"])
    changed = uint(result["changed_bytes"], 1, plan["bytes"])
    output = result["output_sha256"]
    need(re.fullmatch("[0-9a-f]{64}", output) and output != plan["seed_sha256"], "missing changed image")
    if plan["fixture"]:
        need(changed == (197782 if plan["filmic"] else 197064) and output == FIXTURE_IMAGES[meta["fixture"]]
             and output != plan["oracle_sha256"], "incorrect synthetic branch, image or changed-byte count")
    else:
        need(output == plan["oracle_sha256"], "result differs from captured original")
    return times(result) if measure else None


def receipt(meta, action, raw, prior_sha=None):
    summary = validate(meta, action, raw)
    return dict(meta, action=action, prior_sha256=prior_sha, executable_sha256=EXE, core_sha256=proof.CORE,
                comparison="exact" if action != "cpu" else None, result=raw, summary=summary)


def verify_previous(meta, path, pin):
    need(path is not None and meta["fixture"] is None, "real correctness receipt required")
    previous = proof.parse(proof.read(path, pin, 1 << 20))
    need(exact(previous, receipt(meta,"verify",previous["result"])), "unrelated verification receipt")


def run(args):
    archive, programs, original = (p.absolute() for p in (args.directory, args.programs, args.receipt))
    mode, action = args.fixture, args.action
    need(action == "measure" or (args.prior is None and args.prior_sha256 is None), "unexpected prior")
    need(action != "measure" or mode is None, "synthetic timing is disabled")
    if args.out:
        parent = args.out.parent.resolve(strict=True)
        need(not args.out.exists() and all(not parent.is_relative_to(p.resolve())
                                         for p in (archive,programs,original.parent)),
             "use a fresh output outside the evidence directories")
    def verify():
        return proof.gate(archive,programs,original,args.receipt_sha256,mode)
    data, meta = verify()
    if action == "audit":
        need(args.exe is None, "no executable in offline audit")
        return dict(meta, action="audit", comparison=None)
    need(args.out is not None, "store the private output receipt")
    if action == "measure":
        verify_previous(meta,args.prior,args.prior_sha256)
    executable(args.exe)
    command = "--"+action+("-fixture" if mode else "")
    proc = subprocess.run([str(args.exe), command, str(archive), str(programs), meta["input_sha256"]],
                          input=data, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=150)
    del data
    need(proc.returncode == 0 and not proc.stderr and 0 < len(proc.stdout) <= 1 << 20,
         f"comparison exited {proc.returncode} " + proc.stderr.decode(errors="replace")[:512])
    executable(args.exe)
    need(exact(meta, verify()[1]), "input or receipt changed during replay")
    if action == "measure":
        verify_previous(meta,args.prior,args.prior_sha256)
    return receipt(meta,action,proof.parse(proc.stdout),args.prior_sha256)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("directory", type=Path)
    cli.add_argument("programs", type=Path)
    cli.add_argument("receipt", type=Path)
    cli.add_argument("--receipt-sha256")
    cli.add_argument("--fixture", choices=proof.FIXTURES)
    cli.add_argument("--action", choices=("audit","cpu","verify","measure"), default="audit")
    cli.add_argument("--exe", type=Path)
    cli.add_argument("--out", type=Path)
    cli.add_argument("--prior",type=Path)
    cli.add_argument("--prior-sha256")
    args = cli.parse_args()
    report = run(args)
    if args.out:
        with args.out.open("x",encoding="utf-8") as f:
            json.dump(report,f,indent=2,sort_keys=True,allow_nan=False)
    print(json.dumps(dict(action=args.action,fixture=args.fixture,input=report["input_sha256"],
                          comparison=report["comparison"],score=False,summary=report.get("summary"))))


if __name__ == "__main__":
    main()
