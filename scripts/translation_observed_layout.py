"""Audit the frozen observed-01/adaptive-01 baseline using SDK dxc -dumpbin.

python -IB scripts/translation_observed_layout.py <observed-01> <dxc.exe> <private.json>
requires blake3. Inputs, profile summaries and outputs remain private.
Ranked coverage is reported time for a whole event, never a savings estimate.
The counts below are static call sites. Natural loops do not imply a trip
count or lane occupancy. The compiler may use a different mode at PSO creation.
No actual invocation, selected binding, residency or alias safety is proved.
"""
import argparse
import ast
from collections import Counter
import csv
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from translation_shader_inventory import require
from translation_wave_work import MAX_BYTES, kind, parse


# This decision is about one specific validated export. A later export needs
# its own independent receipt, not a digest derived from the file under test.
PINS = {
    "selection.json": "8648435d5f62ea062a3b37dcd75f98575b34b0a6c3c165cb0e54c251129b1d3e",
    "sources.txt": "436f0668dc3b25d0420b13e1a4dbd1826ee9775bb285011a2a675b394c8db0a1",
    "adaptive-01.log": "52913dad3139111b2d1c413be75c915244c5a7d51d793549ae5f17ccbf8baa15",
    "adaptive-01/layout.tsv": "b5d8b81f75e7b2ef6b5fead8801dcbfe9dfb8c2e49acaf07c6a2325f3942a2c7",
    "adaptive-01/settings.txt": "881a4237ccc0541fffb47ab0a6954eb22572930472ab5e9f43994254895bb602",
    "adaptive-01/declined.txt": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
}
SDK = {
    "dxc.exe": "073a5d88b2643622905677ef463d1ca3d4dcc7ae4a8295431d36377a57e599d8",
    "dxcompiler.dll": "495033935c058fc6d318ac257afdfa910795bf41b7e5ba905a0e7191dc8bd4fa",
}
STAGES = {"Cs": "compute", "Ps": "pixel", "Ms": "mesh", "Vs": "vertex"}
CAP = {"Cs": 64, "Ps": 36, "Ms": 28, "Vs": 28}
READS = {"rawBufferLoad", "sample", "sampleLevel", "sampleGrad", "sampleBias",
         "textureGather", "sampleCmpLevelZero", "bufferLoad", "textureLoad", "getDimensions"}
PLANS = ("singles", "restore", "coalesced")


def checked(path, sha):
    data = path.read_bytes()
    require(hashlib.sha256(data).hexdigest() == sha, f"wrong SHA-256 for {path.name}")
    return data


def decode(record):
    m = dict(record)
    for key in ("root", "width", "indexed", "bundle"):
        m[key] = int(m[key])
    for key in ("table", "views", "cbvs", "root_srvs", "root_uavs"):
        m[key] = ast.literal_eval(m[key])
    words = []
    for row in m["rows"].split("|"):
        index, slot, tag, dword = row.split(",")
        require(int(index) == len(words), "not a dense physical layout")
        words.append((int(slot), tag, int(dword)))
    m["rows"] = words
    return m


def layout(m):
    stage, words, root, width = (m[k] for k in ("stage", "rows", "root", "width"))
    table, bundle, indexed = (m[k] for k in ("table", "bundle", "indexed"))
    require(0 < width <= root <= CAP[stage] and width == (len(words) + 3) & ~3,
            "stage cap or physical row mismatch")
    require(0 <= indexed <= len(table) <= 255 and 0 <= bundle <= len(table) and bundle != 1,
            "bad table sizes")
    require([v[0] for v in table] == list(range(len(table))) and
            len(set((slot, entry) for _, slot, entry, _ in table)) == len(table),
            "ambiguous or nonconsecutive table")
    require(all(shape in (1, 2, 4, 5, 6, 7, 10, 130, 132) or (shape == 11 and reg < 16)
                for reg, _, _, shape in table), "unsupported SRV shape")
    base = len(words) - indexed
    require(base > 0 and all(tag != "Other(268)" for _, tag, _ in words[:base]),
            "missing prefix or stray index")
    zero = [i for i, (_, tag, _) in enumerate(words) if tag == "Other(266)"]
    require(len(zero) == int(stage != "Cs") and
            sum(tag == "Other(265)" for _, tag, _ in words) == int(m["form"] == "quad"),
            "incorrect USER_ZERO or quad mask")
    remaining = len(table) - indexed
    if indexed and remaining:
        require(remaining == bundle and bundle >= 2, "partially indexed bundle")
    for i, (slot, tag, dword) in enumerate(words[base:]):
        require(tag == "Other(268)" and slot == table[i][1] and
                dword == (i | (256 if remaining else 0)), "incorrect indexed suffix")
    for i, (reg, _, _, bound) in enumerate(m["views"]):
        require(reg == i + 128 and reg in m["root_srvs"] and 0 < bound <= 65536 and not bound % 4,
                "bad promoted raw view")

    # The exporter omits sampler tables, unpromoted root CBVs and table UAVs.
    # Keep their total charge from root_dwords. Never treat them as free.
    retained = (remaining - bundle + 1 if remaining and bundle >= 2 else remaining)
    floor = width + retained + 2 * len(m["cbvs"])
    floor += sum(1 if r == 252 else 2 for r in m["root_srvs"])
    floor += sum(1 if r < 64 else 2 for r in m["root_uavs"])
    require(root >= floor, "unaccounted root underflow")
    prefix_width = (base + 3) & ~3
    # Drop only the index suffix, preserving USER_ZERO, shift bits and registers.
    # Singles keep any already-bound bundle. Restore reinstates the planner's
    # initial partition. Coalesced reissues *all* views as one contiguous run,
    # potentially including an existing bundle and its CPU publication cost.
    charge = root - width + prefix_width
    restored = len(table) - max(0, bundle - 1)
    proposals = {"singles": charge + indexed, "restore": charge - retained + restored,
                 "coalesced": charge - retained + 1} if indexed else {}
    return dict(stage=stage, root=root, width=width, prefix_width=prefix_width, indexed=indexed,
                original_bundle=bundle, retained=remaining, zero=zero[0] if zero else None,
                prefix_words=base, carried_root_cost=root - floor, projections=proposals,
                packed_shifts=m["packed"] == "true", table_count=len(table))


def graph_of(listing):
    # The scheduling reader accepts calls but not standalone TGSM stores.
    # Preserve their SSA inputs and position as opaque statements for CFG
    # purposes only. No movement or liveness inference is done here.
    return parse(re.sub(r"(?m)^  store ", "  call opaque_store ", listing))


def inspect_calls(m, plan, graph):
    """Resolve exact b0 DWORD -> heap -> annotation -> read SSA edges.

    Accept only a direct cbuffer extract with the original graphics zero
    dependency (compute uses static rows). Exclude all other heap chains,
    t252 and statically bound t128+ from the estimated convertible sites.
    """
    _, loops, _ = graph.regions()
    bound, heap, annotated, cbrows, offsets, suffix, handles = {}, {}, {}, {}, {}, {}, {}
    counts = Counter()
    operations = Counter()
    indexed = [dict(reg=r, slot=s, entry=e, shape=k, sites=0, loop_sites=0)
               for r, s, e, k in m["table"][:plan["indexed"]]]
    raw = {r: dict(reg=r, max_bytes=bound_bytes, sites=0, loop_sites=0)
           for r, _, _, bound_bytes in m["views"]}
    used = Counter()
    for b, block in graph.code.items():
        for v, op, args in block:
            if "createHandleFromBinding" in op:
                match = re.search(r"ResBind \{ i32 (\d+), i32 (\d+), i32 (\d+), i8 (\d+) \}", op)
                if match:
                    bound[v] = tuple(map(int, match.groups()))
            elif "createHandleFromHeap" in op:
                match = re.search(r"i32 218, i32 (%?\d+), i1 (true|false), i1 (true|false)\)$", op)
                require(match, "unknown heap producer")
                index, sampler, nonuniform = match.groups()
                counts["sampler_heap" if sampler == "true" else "resource_heap"] += 1
                if index.startswith("%") and int(index[1:]) in suffix:
                    require(sampler == nonuniform == "false", "wrong indexed heap or uniformity")
                    heap[v] = suffix[int(index[1:])]
            elif "annotateHandle" in op:
                parent, = args
                if parent in bound:
                    annotated[v] = bound[parent]
                if parent in heap:
                    reg = heap[parent]
                    encoded = indexed[reg]["shape"]
                    match = re.search(r"ResourceProperties \{ i32 (\d+), i32 (\d+) \}\)$", op)
                    extra = 0 if encoded == 11 else 1029 if encoded & 128 else 1033
                    require(match and tuple(map(int, match.groups())) == (encoded & 127, extra),
                            "mismatched indexed view shape")
                    handles[v] = reg
            elif "cbufferLoadLegacy.i32" in op and annotated.get(args[0]) == (0, 0, 0, 2):
                match = re.search(r", i32 (%?\d+)\)$", op)
                require(match, "unknown b0 load")
                index = match[1]
                dynamic = index.startswith("%")
                row = offsets.get(int(index[1:])) if dynamic else int(index)
                if row is not None:
                    cbrows[v] = (row, dynamic)
            elif op.startswith("extractvalue %dx.types.CBufRet.i32 ") and args[0] in cbrows:
                row, dynamic = cbrows[args[0]]
                lane = int(op.rsplit(", ", 1)[1])
                word = 4 * row + lane
                require(0 <= lane < 4 and word < plan["width"], "bad b0 lane")
                if word == plan["zero"] and not dynamic:
                    offsets[v] = 0
                if word >= plan["prefix_words"]:
                    reg = word - plan["prefix_words"]
                    require(reg < len(indexed) and dynamic == (plan["zero"] is not None),
                            "padding or missing USER_ZERO in indexed input")
                    suffix[v] = reg
            elif op.startswith("add i32 ") and len(args) == 1 and args[0] in offsets:
                if match := re.fullmatch(r"add i32 (?:(\d+), %\d+|%\d+, (\d+))", op):
                    offsets[v] = offsets[args[0]] + int(match[1] or match[2])
            elif args and args[0] in handles:
                op_name = kind(op)
                require(op_name in READS, "unexpected indexed resource operation")
                site = indexed[handles[args[0]]]
                site["sites"] += 1
                site["loop_sites"] += int(b in loops)
                operations[op_name] += 1
            elif args and args[0] in annotated:
                reg, end, space, cls = annotated[args[0]]
                if cls == 0 and space == 1 and reg == end and kind(op) == "rawBufferLoad":
                    if reg == 252:
                        counts["list_read_sites"] += 1
                    elif reg in raw:
                        raw[reg]["sites"] += 1
                        raw[reg]["loop_sites"] += int(b in loops)
            require(not any(a in handles for a in args[1:]), "alternate indexed resource operand")
            used.update(arg for arg in args if arg in suffix or arg in heap)
    require(all(arg not in suffix and arg not in heap and arg not in handles
                for edge in graph.incoming.values() for arg in edge), "indexed phi input")
    expected = Counter(range(len(indexed)))
    require(all(Counter(mapping.values()) == expected for mapping in (suffix, heap, handles)),
            "ambiguous indexed handle mapping")
    require(all(used[k] == 1 for k in (*suffix, *heap)), "extra indexed operand use")
    return dict(indexed_views=indexed, root_views=list(raw.values()), operations=dict(operations),
                sites=sum(operations.values()), loop_sites=sum(t["loop_sites"] for t in indexed),
                raw_sites=operations["rawBufferLoad"], list_read_sites=counts["list_read_sites"],
                residual_heap_handles=counts["resource_heap"] - len(indexed),
                sampler_heap_handles=counts["sampler_heap"])

def candidates(event, programs):
    """Require both PS variants when inferring static event eligibility."""
    ids = event["ids"]
    forms = ("base", "quad") if event["stages"][-1] == "pixel" else ("base",)
    costs = {}
    for form in forms:
        stages = [programs[h]["quad" if s == "pixel" and form == "quad" else "base"]
                  for h, s in zip(ids, event["stages"])]
        require(sum(m["root"] for m in stages) <= 64, "baseline over budget")
        prices = {}
        for name in PLANS:
            roots = [m["projections"].get(name, m["root"]) for m in stages]
            fits = sum(roots) <= 64 and all(n <= CAP[m["stage"]] for n, m in zip(roots, stages))
            prices[name] = dict(roots=roots, fits=fits,
                                no_stage_growth=all(n <= m["root"] for n, m in zip(roots, stages)))
        costs[form] = dict(roots=[m["root"] for m in stages], prices=prices,
                           indexed=sum(m["indexed"] for m in stages),
                           sites=sum(m["sites"] for m in stages),
                           loop_sites=sum(m["loop_sites"] for m in stages))
    # Each changed stage must fit on its own. An unchanged stage contributes
    # its full root cost. Never infer a win from a decline or replacement.
    results = {}
    for name in PLANS:
        ready = (not event["known_replacement"] and
                 all(c["indexed"] and c["prices"][name]["fits"] for c in costs.values()))
        results[name] = dict(fits=bool(ready), no_stage_growth=bool(
            ready and all(c["prices"][name]["no_stage_growth"] for c in costs.values())))
    return dict(ids=ids, known_replacement=event["known_replacement"], matched=event["matched"],
                balanced_ms_per_frame=event["balanced_ms_per_frame"], costs=costs, plans=results)


def summaries(programs, ranked):
    stats = {}
    for stage in STAGES:
        for form in (("base", "quad") if stage == "Ps" else ("base",)):
            models = [record[form] for record in programs.values() if record["base"]["stage"] == stage]
            totals = Counter()
            for m in models:
                totals["modules"] += 1
                totals["with_indices"] += int(m["indexed"] > 0)
                for field in ("indexed", "table_count", "sites", "loop_sites", "raw_sites",
                              "residual_heap_handles", "list_read_sites"):
                    totals[field] += m[field]
                totals["root_views"] += len(m["root_views"])
                totals["root_view_sites"] += sum(v["sites"] for v in m["root_views"])
                for plan, cost in m["projections"].items():
                    totals[plan + "_within_cap"] += int(cost <= CAP[stage])
                    totals[plan + "_no_growth"] += int(cost <= m["root"])
            stats[stage + "." + form] = dict(totals)
    counts = Counter()
    for r in ranked:
        if r["matched"]:
            counts["matched"] += 1
            counts["known_replacement"] += int(r["known_replacement"])
            for name, plan in r["plans"].items():
                counts[name + "_fits"] += int(plan["fits"])
                counts[name + "_no_growth"] += int(plan["no_stage_growth"])
    return dict(by_form=stats, matched_events=dict(counts))


def raw_only(report):
    """Restricted alternative. Keep mixed stages on the adaptive ABI."""
    programs = report["programs"]

    def eligible(m):
        return (bool(m["indexed_views"]) and all(t["shape"] == 11 for t in m["indexed_views"])
                and m["projections"]["singles"] <= CAP[m["stage"]])

    stages = [forms["base"] for forms in programs.values() if eligible(forms["base"])]
    counts = Counter()
    for event in report["events"]:
        if not event["matched"] or event["known_replacement"]:
            continue
        variants = [[programs[h].get(form, programs[h]["base"]) for h in event["ids"]]
                    for form in event["costs"]]
        # Caps of 28 and 36 together bound a pair even with mixed policies.
        if all(any(eligible(m) for m in pair) for pair in variants):
            counts["any_stage"] += 1
            counts["all_indexed_stages"] += int(all(
                not m["indexed"] or eligible(m) for pair in variants for m in pair))
            counts["any_loop"] += int(all(
                any(eligible(m) and m["loop_sites"] for m in pair) for pair in variants))
    return dict(base_modules=len(stages), base_sites=sum(m["sites"] for m in stages),
                base_loop_sites=sum(m["loop_sites"] for m in stages), matched_events=dict(counts))


def audit(root, dxc):
    from blake3 import blake3

    files = {name: checked(root / name, digest) for name, digest in PINS.items()}
    dxc = dxc.resolve(strict=True)
    require(dxc.name.lower() == "dxc.exe", "expected SDK dxc.exe")
    for name, sha in SDK.items():
        checked(dxc.parent / name, sha)
    selection = json.loads(files["selection.json"])
    sources = selection["sources"]
    require(sorted(sources) == files["sources.txt"].decode().splitlines() and
            selection["sources_sha256"] == PINS["sources.txt"], "wrong selection")
    expected = {(h, f) for h, r in sources.items()
                for f in (("base", "quad") if r["stage"] == "pixel" else ("base",))}
    require(not files["adaptive-01/declined.txt"] and
            f"observed bindings sources={len(sources)} validated={len(expected)}"
            in files["adaptive-01.log"].decode(), "incomplete SDK replay")
    folder = root / "adaptive-01"
    require({p.name for p in folder.glob("*.dxil")} == {f"{h}.{f}.dxil" for h, f in expected},
            "missing or extra modules")
    programs = {h: {} for h in sources}
    rows = csv.DictReader(files["adaptive-01/layout.tsv"].decode().splitlines(), delimiter="\t")
    for record in rows:
        m = decode(record)
        key = m["source"][:16]
        form = m["form"]
        require((key, form) in expected and sources[key]["blake3"] == m["source"] and
                sources[key]["stage"] == STAGES[m["stage"]], "wrong source or stage")
        expected.remove((key, form))
        path = folder / f"{key}.{form}.dxil"
        require(32 <= path.stat().st_size <= MAX_BYTES, "invalid module size")
        data = path.read_bytes()
        require(blake3(data).hexdigest() == m["module"] and data[:4] == b"DXBC" and
                struct.unpack_from("<I", data, 24)[0] == len(data), "wrong module")
        plan = layout(m)
        listing = subprocess.check_output([str(dxc), "-dumpbin", str(path)], text=True, timeout=20)
        require(path.read_bytes() == data, "module changed during disassembly")
        calls = inspect_calls(m, plan, graph_of(listing))
        programs[key][form] = dict(**plan, **calls, module_blake3=m["module"],
                                   module_sha256=hashlib.sha256(data).hexdigest())
    require(not expected, "missing metadata")
    ranked = [candidates(event, programs) for event in selection["events"]]
    return dict(schema="puffin-observed-layout-v1", files=PINS, sdk=SDK, programs=programs,
                events=ranked, summary=summaries(programs, ranked))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("observed", type=Path)
    parser.add_argument("dxc", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    report = audit(args.observed, args.dxc)
    document = (json.dumps(report, sort_keys=True, allow_nan=False, indent=2) + "\n").encode()
    with args.out.open("xb") as stream:
        stream.write(document)
    print(json.dumps(report["summary"], sort_keys=True))
    print("Raw-only singles", json.dumps(raw_only(report), sort_keys=True))
    print("SHA-256", hashlib.sha256(document).hexdigest())
