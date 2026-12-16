"""Verify fixed-root, pre-biased pixel page offsets on five private SDK pairs.

python -IB scripts/translation_pixel_pages.py <pages-archive> <pages-control> [--out receipt.json]

The control must be the device-limit replay. It uses the usual packed bias
and the shifted pixel record. A page variant keeps *every* original binding
and changes only two selected address terms. Preserve load block, operand
order, raw handle, method, mask, alignment, every literal and every other
use. Prove b0 segment isolation, exact non-DXIL chunks and remaining ABI.

For each selected root r, A is its ordinary aligned offset inside a live
backing buffer, b = 4*((packed >> (2*(r-128))) & 3), P = floor(A/2**30)*2**30.
A + b + d = P + ((A-P)+b) + d for every verified literal displacement d.
A is 16-byte aligned, so A-P+b never crosses the page. The shader receives
(A-P)+b once and the unchanged root register must receive buffer_base+P.
This checks static address identities. Only the host can prove the actual
buffer, live ranges, physical page, snapshot epoch, bias and record contents.
No runtime correctness, invocation counts or timing can be inferred.
"""
import argparse
from collections import Counter
from dataclasses import asdict, replace
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_draw_packet as packet
import translation_mesh_joint as joint
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import require
import translation_mesh_projection as model
import translation_pixel_biased as biased
import translation_pixel_projection as fed


# New reference fingerprints because the original PILOT used different heap
# limits. Include trusted slot/entry metadata, both masks, MS, base and shifted
# PS hashes. The page candidate itself is independently checked, never pinned.
CONTROL = {
    "4d13d75c51c8ffca+0fb6c60a7fb33330": "bee50165178dfe29de87fa62d6436be9c82aec337033da13241deebff3cf1b0a",
    "adc5c689b0552cc2+64ea0f3428db6a24": "a493bab0ff7b383e90d54d7e7ee38ee0d264512a586c12eee8af8546aca12403",
    "adc5c689b0552cc2+d3bf7d8dc468a3d7": "84a2eb0f29eafdd2177cd11b9fc5f22e27e1bcb15228b194643dc9a9f9de4943",
    "b7a81f5b96f4ca93+43e24028d4a1faef": "0161dc98aa77b5b26965aee6beff81993435dd2fe1c6adb63c68753e4e33a2f5",
    "b7a81f5b96f4ca93+ee78da6862364ddd": "d071ed62f2ea15402297fa28b8a135be771202d4f5b4d4006cc1ea9601111d72",
}
PAGE_BYTES = 1 << 30


def fingerprint(key, plan, slots, blobs):
    data = [key, asdict(plan), asdict(slots["ms"]), asdict(slots["ps"]),
            [joint.digest(blob) for blob in blobs]]
    return joint.digest(json.dumps(data, sort_keys=True, separators=(",", ":")).encode())


def receipts(text, control):
    joint.sdk_log(text, "archived_fed_packets")
    joint.sdk_log(control, "archived_relocate_pixel")
    require(not any(line.startswith(("fed ", "biased ", "biased-common ", "projected ",
                                     "relocated ", "segment ", "skipped ", "declined "))
                    for line in text.splitlines()), "mixed or failed page selection")
    lines = ["biased-common " + line[6:] if line.startswith("pages ") else line
             for line in text.splitlines()]
    plans, skipped = biased.common_receipt("\n".join(lines))
    require(not skipped and plans.keys() == joint.PILOT.keys() == CONTROL.keys()
            and all(p.heap == 606783 for p in plans.values()), "wrong page cohort or heap")
    limits = [line for line in control.splitlines() if line.startswith("device limits")]
    require(limits == ["device limits heap=999999 title=606782"]
            and "pixel relocation checked=5 accepted=5 linked=0" in control.splitlines()
            and not any(line.startswith(("pages ", "biased", "fed ", "projected ", "skipped "))
                        for line in control.splitlines()), "wrong control mode or limits")
    slots, declines = packet.receipt(control)
    require(not declines and slots.keys() == plans.keys(), "wrong control cohort")
    for key, p in plans.items():
        pair = slots[key]
        require(set(pair) == {"ms", "ps"} and pair["ms"].width == p.offset and
                p.offset + pair["ps"].width == p.suffix, "wrong page segment layout")
    return plans, slots


def roots(trace, plan):
    """Singleton t128+ space1 bindings, including unselected ordinary roots."""
    found = {}
    for bind in trace.ops:
        if bind.name != fed.BIND:
            continue
        reg, high, space, cls = model.words(bind.args[1])
        if (space, cls) != (1, 0) or high < 128 or reg >= 252:
            continue
        require(reg == high and reg not in found and bind.args[0] == fed.num(217)
                and bind.args[2:] == (fed.num(reg), fed.num(0, 1)), "changed raw root")
        uses = trace.users[bind.result]
        require(len(uses) == 1 and uses[0].name == fed.ANNOTATE
                and uses[0].args[:2] == (fed.num(216), bind.result)
                and model.words(uses[0].args[2]) == (11, 0), "raw annotation escaped")
        ann = uses[0]
        reads = trace.users[ann.result]
        require(reads and all(op.name == fed.RAW + "f32" and op.args[1] == ann.result
                              for op in reads), "missing raw read or handle escaped")
        found[reg] = (bind, ann, reads)
    require(set(found) == plan.complete.regs, "changed root inventory")
    return found


def control(trace, plan):
    # Reuse the full original logical-end and packed-shift proof. Undo its
    # older heap projection normalization. Only a bias operand may change.
    bounds, removed = biased.control(trace, plan)
    for reg, (bind, ann, reads) in roots(trace, plan).items():
        if reg not in plan.regs:
            continue
        trace.omit.remove(bind.result)
        trace.omit.remove(ann.result)
        for read in reads:
            op = trace.change[read.result]
            require(op.args[1] == ("raw", reg), "unexpected normalized handle")
            trace.change[read.result] = replace(op, args=(*op.args[:1], ann.result, *op.args[2:]))
    # For 16-byte-aligned A, A-P <= 2**30-16 and b <= 12.
    require(all(0 < bounds[reg] <= limit <= 65536
                and PAGE_BYTES - 4 + limit <= 0x7fffffff for reg, limit in plan.raw),
            "page-local address overflow")
    return bounds, removed


def candidate(trace, plan):
    # The underlying dominance reader expects every field consumer to
    # define a value. A direct store or branch has no SSA result.
    try:
        fields, row_count = biased.suffix(trace, plan)
    except KeyError as exc:
        raise ValueError("unresolved or effectful page field consumer") from exc
    used, displacements = set(), Counter()
    counts = {}
    for reg, (_, _, reads) in roots(trace, plan).items():
        counts[reg] = len(reads)
        if reg not in plan.regs:
            continue
        mark = biased.marker(reg)
        for read in reads:
            at = read.args[2]
            if at in fields:
                field = at
                trace.change[read.result] = replace(read, args=(*read.args[:2], mark, *read.args[3:]))
            else:
                add = trace.defs.get(at)
                require(add and add.name == "binary" and add.traits == (0,)
                        and len(add.args) == 2, "missing page offset")
                a, b = add.args
                field, k = (a, b) if a in fields else (b, a)
                require(field in fields and model.literal(k) is not None, "unknown page displacement")
                trace.change[at] = replace(add, args=tuple(mark if x == field else x for x in add.args))
                displacements[at] += 1
            require(fields[field] == reg, "suffix lane does not match physical root")
            used.add(field)
    require(used == fields.keys() and all(len(trace.users[d]) == n for d, n in displacements.items()),
            "escaped offset or shared displacement")
    return counts, row_count, len(fields)


def compare(before, after, layout, plan):
    require(plan.suffix == plan.offset + layout.width, "wrong suffix")
    packet.trace(before, layout, plan.offset)
    a = fed.Trace(before, plan.suffix)
    b = fed.Trace(after, plan.width)
    require(a.decls == b.decls, "changed raw call declaration")
    ends, removed = control(a, plan)
    calls, rows, fields = candidate(b, plan)
    old, new = a.residual(), b.residual()
    packet.trace(new, layout, plan.offset)
    require(len(old) == len(new), "unmodeled operation count")
    for i, (x, y) in enumerate(zip(model.normalized(old), model.normalized(new), strict=True)):
        require(x == y, f"unexpected block, call, trait or operand at {i}")
    return dict(loads_by_reg=calls, selected_loads=sum(calls[r] for r in plan.regs),
                required_unbiased_end=ends, removed_bias_ops=removed, added_b0_rows=rows,
                added_fields=fields, residual_ops=len(old))


def check_pair(left, right, layout, plan):
    for data in (left, right):
        require(data[4:20] == joint.dxbc_checksum(data[20:]), "damaged DXBC")
    chunks = [{k: v for k, v in dx.container(x, False).items() if k != b"DXIL"}
              for x in (left, right)]
    require(chunks[0] == chunks[1], "changed non-DXIL chunk")
    a, b = (dx.parse(data, False) for data in (left, right))
    require((a.rows, a.accesses, a.deps) == (b.rows, b.accesses, b.deps)
            and model.width_abi(a, plan.suffix) == model.width_abi(b, plan.width),
            "changed resource, ABI, signature, dependency or b0 width")
    result = compare(a.ops, b.ops, layout, plan)
    return dict(**result, dynamic_sha256=joint.digest(left), pages_sha256=joint.digest(right),
                before=dict(ops=len(a.ops), **model.pressure(a.ops)),
                after=dict(ops=len(b.ops), **model.pressure(b.ops)))


def audit(folder, reference):
    log, control_log = (joint.read(p.with_name(p.name + ".log")) for p in (folder, reference))
    plans, prior = receipts(log.decode(), control_log.decode())
    # Independently verify geometry isolation, pixel relocation and all
    # control file names. Neither ordinary b0 segment may read the suffix.
    replay = packet.audit(reference)
    require(replay["receipt_sha256"] == joint.digest(control_log), "changed control log")
    results, names = {}, set()
    for key, plan in plans.items():
        stem = key.replace("+", ".") + f".{plan.offset}"
        inputs = [joint.read(reference / f"{stem}.{tag}.dxil") for tag in ("ms", "base", "shifted")]
        require(fingerprint(key, plan, prior[key], inputs) == CONTROL[key],
                "untrusted reference, width or selector mapping")
        files = [f"{stem}.{tag}.dxil" for tag in ("dynamic", "pages")]
        names.update(files)
        dynamic, pages = (joint.read(folder / name) for name in files)
        require(dynamic == inputs[2], "control does not match the projected input")
        proof = check_pair(dynamic, pages, prior[key]["ps"], plan)
        results[key] = dict(**proof, offset=plan.offset, suffix=plan.suffix, width=plan.width,
                            selectors=plan.selectors, selected=plan.raw, reference_sha256=CONTROL[key])
    require(names == {f.name for f in folder.glob("*.dxil")}, "unexpected page modules")
    return dict(receipt_sha256=joint.digest(log), reference_receipt_sha256=joint.digest(control_log),
                page_bytes=PAGE_BYTES, pairs=results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("reference", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    data = (json.dumps(audit(args.folder, args.reference), indent=2, sort_keys=True) + "\n").encode()
    if args.out:
        with args.out.open("xb") as out:
            out.write(data)
        print("SHA-256", joint.digest(data))
    else:
        sys.stdout.buffer.write(data)
