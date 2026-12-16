"""Independent audit of LARP_HOT_TABLES=loops versus observed-01/adaptive-01.

Pass the private observed-01 directory and a trial folder containing
layout.tsv, settings.txt, declined.txt, the SDK-validated base and quad
modules, and an adjacent .log. Use --out with a fresh private JSON path.
Requires blake3. Reads LLVM records directly, without running DXC.

Only the initial dense raw singletons may be restored. The original
promotion plan, bundle and any remaining index mapping must survive.
Report final static call sites. Loop tests are applied before cleanup in
the compiler, so the final site counts cannot prove the selection decision.
No driver, draw, resource ownership, invocation count or performance proof.
"""
import argparse
from collections import Counter
import csv
from dataclasses import replace
from hashlib import sha256
import json
from pathlib import Path
import struct
import sys
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_mesh_joint as joint
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import require, Op
import translation_mesh_projection as model
import translation_observed_layout as seen
import translation_pixel_projection as fed
from translation_pixel_projection import num


CONTROL_PROOF = "235d604fa8c78416503d2e47d28bb72a59f3349f69054bb3e7288b4b75c26e59"
PROGRAM_KIND = {"Ps": 0, "Vs": 1, "Cs": 5, "Ms": 13}
SWITCH = "LARP_HOT_TABLES=loops"


def transition(old, new):
    before = seen.layout(old)
    allowed = {"indexed", "module", "width", "rows", "root"}
    require(old.keys() == new.keys() and all(new[k] == old[k] for k in old if k not in allowed),
            "changed order, shape, original bundle, shifts or other bindings")
    k = old["indexed"] - new["indexed"]
    if not k:
        require(old == new, "changed unrelated module or metadata")
        return 0
    require(1 <= k <= min(4, old["indexed"], len(old["table"]) - old["bundle"]),
            "invalid singleton count or opened bundle")
    require(all(t[0] == i and t[3] == 11 for i, t in enumerate(old["table"][:k])),
            "hot prefix must be consecutive raw SRVs")
    n = before["prefix_words"]
    words = old["rows"][:n] + [(s, t, r | k << 9) for s, t, r in old["rows"][n+k:]]
    width = (len(words) + 3) & ~3
    root = old["root"] - old["width"] + width + k
    require(new["rows"] == words and new["width"] == width and new["root"] == root
            and root <= seen.CAP[old["stage"]] and old["module"] != new["module"],
            "incorrect head bits, row packing, root charge or module identity")
    return k


def parts(data, stage):
    tags = [b"SFI0", b"ISG1", b"OSG1"] + ([b"PSG1"] if stage == "Ms" else [])
    tags += [b"PSV0", b"HASH", b"DXIL"]
    require(data[:4] == b"DXBC" and data[4:20] == joint.dxbc_checksum(data[20:])
            and struct.unpack_from("<III", data, 20) == (1, len(data), len(tags)), "bad DXBC")
    modules = {}
    pos = 32 + 4 * len(tags)
    for j, tag in enumerate(tags):
        require(dx.u32(data, 32 + 4*j) == pos and data[pos:pos+4] == tag, "unexpected part")
        end = pos + 8 + dx.u32(data, pos+4)
        require(end <= len(data), "short part")
        modules[tag] = data[pos+8:end]
        pos = end
    dxil = modules.pop(b"DXIL")
    require(pos == len(data) and len(modules[b"SFI0"]) == 8 and modules[b"HASH"] == bytes(20)
            and len(dxil) % 4 == 0 and struct.unpack_from("<II4sIII", dxil) ==
            ((PROGRAM_KIND[stage] << 16) | 0x66, len(dxil)//4, b"DXIL", 0x106, 16, len(dxil)-24),
            "unexpected stage or DXIL version")
    return modules, dx.records(dxil[24:])


def instructions(rec, types, values):
    """Puffin records including long compute CFGs, LDS and atomic operations.

    Keep numerical signature operands verbatim. No signature change is
    allowed. Phi values use signed relative IDs, all other refs unsigned.
    """
    total, = rec[12][0][1]
    require(rec[12][0][0] == 1 and 0 < total <= 4096, "oversized or unknown CFG")
    simple = {2: ("binary", 2), 3: ("cast", 1), 20: ("load", 1), 26: ("extract", 1),
              28: ("compare", 2), 29: ("select", 3), 38: ("atomic", 2),
              44: ("store", 2), 46: ("cmpxchg", 3)}
    n, block = len(values), 0
    ops = []
    for code, line in rec[12][1:]:
        result = code not in (10, 11, 44)
        if code == 34:
            require(line[:2] == (0, 32768) and types[line[2]][0] == 21, "bad call")
            _, ret, *params = types[line[2]][1]
            symbol, name = values[n - line[3]]
            require(symbol == "symbol" and name.startswith("dx.op.") and len(line) == 4 + len(params),
                    "call type")
            result = types[ret][0] != 2
            traits, refs = line[:3], line[4:]
        elif code == 16:
            require(len(line) >= 3 and len(line) % 2, "bad phi")
            name, traits, refs = "phi", line[::2], map(dx.signed, line[1::2])
        elif code in (10, 11):
            require((code == 10 and not line) or (code == 11 and len(line) in (1, 3)
                    and all(t < total for t in line[:2])), "bad edge")
            name, traits, refs = "term", line[:2], line[2:]
        elif code == 43:
            name, traits, refs = "gep", line[:2], line[2:]
        else:
            require(code in simple, "unexpected record")
            name, count = simple[code]
            traits, refs = line[count:], line[:count]
        args = tuple(values.get(n - r, n - r) for r in refs)
        ops.append(Op(block, name, traits, args, n if result else None))
        n += result
        block += name == "term"
    require(block == total and ops[-1].name == "term", "invalid CFG")
    return ops


def metadata(rec, values):
    # Compute programs have no dx.viewIdState. Keep signatures and any
    # view state exact and preserve every named node other than the two
    # intentional changes to the resource list and the b0 byte length.
    nodes, named, pending, kinds = [], {}, None, []
    for tag, args in rec[15]:
        if tag == 1:
            nodes.append(bytes(args).decode("ascii"))
        elif tag == 2:
            nodes.append(values[args[1]])
        elif tag == 3:
            nodes.append(tuple(nodes[v-1] if v else None for v in args))
        elif tag == 4:
            pending = bytes(args).decode("ascii")
        elif tag == 10:
            require(pending and pending not in named and len(args) == 1, "ambiguous metadata")
            named[pending] = nodes[args[0]]
            pending = None
        else:
            require(tag == 6, "unsupported metadata")
            kinds.append(args)
    entry, name, sigs, resources, props = named.pop("dx.entryPoints")
    require(entry == ("symbol", "main") and name == "main" and resources == named["dx.resources"],
            "wrong main or resource metadata")
    return named, props, sigs, kinds


def strip_psv(data, k):
    count = dx.u32(data, 52)
    require(dx.u32(data, 0) == 48 and dx.u32(data, 56) == 24 and count > k,
            "unexpected PSV")
    items = [struct.unpack_from("<6I", data, 60 + 24*i) for i in range(count)]
    left = []
    for r in range(k):
        target = (4, 2, r, r, 11, 0)
        require(items.count(target) == 1, "missing or duplicate fixed raw PSV entry")
    for item in items:
        if item[0] in (3, 4, 5) and item[1] == 2 and item[2] < k:
            require(item == (4, 2, item[2], item[2], 11, 0), "overlapping fixed SRV")
        else:
            left.append(struct.pack("<6I", *item))
    return (data[:52] + struct.pack("<I", count-k) + data[56:60] +
            b"".join(left) + data[60+24*count:])


def module(data, m, k):
    chunks, rec = parts(data, m["stage"])
    types, values, decl = dx.declarations(rec)
    named, props, sigs, kinds = metadata(rec, values)
    ops = instructions(rec, types, values)
    chunks[b"PSV0"] = strip_psv(chunks[b"PSV0"], k)
    srvs, *other = named["dx.resources"]
    # In this cohort every changed program already declares a raw SRV.
    # Reject a flag change unless the direct heap itself becomes unused.
    static, raw_ptr, remaining = {}, set(), []
    for i, item in enumerate(srvs):
        idx, ptr, name, space, reg, count, shape, stride, extra = item
        require(idx == num(i), "bad SRV ordinal")
        if space == num(2) and model.literal(reg) in range(k):
            r = model.literal(reg)
            require(r not in static and (name, count, shape, stride, extra) ==
                    ("", num(1), num(11), num(0), None), "bad fixed declaration")
            static[r] = ptr
        else:
            if shape == num(11):
                raw_ptr.add(ptr)
            remaining.append((num(len(remaining)), *item[1:]))
    require(len(raw_ptr) == 1 and set(static) == set(range(k)) and
            all(ptr in raw_ptr for ptr in static.values()), "wrong raw resource metadata")
    named["dx.resources"] = (tuple(remaining), *other)
    heap = any(op.name == fed.HEAP and op.args[2] == num(0, 1) for op in ops)
    sfi = int.from_bytes(chunks[b"SFI0"], "little")
    require(props[0] == num(0) and model.literal(props[1]) & 16 and
            bool(model.literal(props[1]) & (1 << 30)) == bool(sfi & (1 << 25)) == heap,
            "wrong static raw or direct heap flag")
    # Let SFI0.25 and ShaderFlags.30 vary only with actual view heap use.
    chunks[b"SFI0"] = (sfi & ~(1 << 25)).to_bytes(8, "little")
    props = (props[0], num(model.literal(props[1]) & ~(1 << 30), props[1][1]), *props[2:])
    shader = SimpleNamespace(abi=(chunks, kinds, (named, props), decl, rec[17], sigs))
    return model.width_abi(shader, m["width"]), ops


def b0(trace, m, prefix):
    """Extract each physical b0 operand as a checked prefix or index token."""
    zero = [i for i, (_, t, _) in enumerate(m["rows"]) if t == "Other(266)"]
    zero = zero[0] if zero else None
    fields, removed, boot = {}, set(), None
    loads = trace.users[trace.cb]
    require(loads and all(o.name == fed.CB and o.args[:2] == (num(59), trace.cb) for o in loads),
            "unexpected b0 use")
    if zero is not None:
        fixed = [r for r in loads if model.literal(r.args[2]) is not None]
        require(len(fixed) == 1 and fixed[0].block == 0 and
                fixed[0].args[2] == num(zero//4), "bad USER_ZERO bootstrap")
        extracts = trace.users[fixed[0].result]
        require(len(extracts) == 1 and extracts[0].block == 0 and
                extracts[0].traits == (zero % 4,), "bad USER_ZERO lane")
        boot = extracts[0].result
    for read in loads:
        addr = read.args[2]
        row = model.literal(addr)
        if row is None:
            require(boot is not None, "unexpected dynamic compute row")
            if addr == boot:
                row = 0
            else:
                add = trace.defs[addr]
                require(add.name == "binary" and add.traits == (0,) and add.args[1] == boot
                        and all(u in loads for u in trace.users[addr]), "unproved dynamic b0 address")
                row = model.literal(add.args[0])
                removed.add(addr)
        require(row is not None and 0 <= 4*row < m["width"] and trace.users[read.result],
                "bad user row")
        for ex in trace.users[read.result]:
            require(ex.name == "extract" and ex.args == (read.result,) and
                    ex.traits in ((0,), (1,), (2,), (3,)), "unexpected user lane")
            at = 4*row + ex.traits[0]
            require(at < len(m["rows"]), "read of b0 padding")
            if at == zero:
                require(ex.result == boot, "secondary USER_ZERO read")
            if at >= prefix:
                require(at not in fields, "duplicated indexed lane")
                fields[at] = ex.result
            else:
                trace.change[ex.result] = replace(ex, args=(("user", at),), traits=())
        removed.add(read.result)
    require(set(fields) == set(range(prefix, len(m["rows"]))), "incomplete index suffix")
    require(trace.users[trace.defs[trace.cb].args[1]] == [trace.defs[trace.cb]], "escaped b0 handle")
    trace.omit.update(removed | set(fields.values()) | {trace.cb, trace.defs[trace.cb].args[1]})
    return fields


def table_tokens(ops, m, original, k):
    """Check all previously indexed table operands and each raw use.

    Remove only proven b0 address helpers and handle producers. Substitute
    exact source field or binding tokens for remaining consumers.
    """
    trace = fed.Trace(ops, m["width"])
    prefix = len(original["rows"]) - original["indexed"]
    fields = b0(trace, m, prefix)
    static = {}
    for op in ops:
        if op.name == fed.BIND:
            lo, hi, space, kind = model.words(op.args[1])
            if (space, kind) == (2, 0) and lo < original["indexed"]:
                require(lo == hi and lo not in static and op.args[0] == num(217) and
                        op.args[2:] == (num(lo), num(0, 1)), "wrong raw register or nonuniform binding")
                static[lo] = op
    require(set(static) == set(range(k)), "unexpected static handle")
    edges = {o.block: o.traits for o in ops if o.name == "term"}
    _, loops, _ = model.wave.Graph(dict.fromkeys(edges), edges, {}).regions()
    sites = []
    for reg, slot, entry, shape in original["table"][:original["indexed"]]:
        if reg < k:
            producer = static[reg]
        else:
            src = fields[prefix + reg - k]
            uses = trace.users[src]
            require(len(uses) == 1 and uses[0].name == fed.HEAP and
                    uses[0].args == (num(218), src, num(0, 1), num(0, 1)), "wrong heap producer")
            producer = uses[0]
        uses = trace.users[producer.result]
        prop = (shape & 127, 0 if shape == 11 else 1029 if shape & 128 else 1033)
        require(len(uses) == 1 and uses[0].name == fed.ANNOTATE
                and uses[0].args[:2] == (num(216), producer.result)
                and model.words(uses[0].args[2]) == prop, "mismatched or escaped indexed view")
        ann = uses[0]
        trace.omit.update((producer.result, ann.result))
        reads = Counter()
        cyclic = 0
        for use in trace.users[ann.result]:
            method = use.name.split(".")
            require(len(method) >= 3 and method[2] in seen.READS and use.args[1] == ann.result
                    and use.result is not None, "unsupported promoted resource use")
            if method[2] == "rawBufferLoad":
                require(shape == 11 and use.args[0] == num(139) and use.args[3] == (3, 3, ())
                        and use.args[5] == num(4) and model.literal(use.args[4]) in (1, 3, 7, 15),
                        "bad raw read shape")
            reads[use.name] += 1
            cyclic += int(use.block in loops)
            token = ("promoted", reg, slot, entry, shape)
            trace.change[use.result] = replace(use, args=(use.args[0], token, *use.args[2:]))
        require(reads, "dead promoted handle")
        sites.append(dict(reg=reg, slot=slot, entry=entry, shape=shape, sites=sum(reads.values()),
                          loop_sites=cyclic, methods=dict(reads)))
    return sites, trace.residual()


def site_check(sites, prior):
    simple = [{k: v for k, v in s.items() if k != "methods"} for s in sites]
    require(simple == prior["indexed_views"], "binding count differs from independent control disassembly")


def ordered_compare(left, right):
    """Compare SSA graphs allowing only within-block scalar scheduling.

    Assign a common token to each operation with the same block, opcode,
    traits, ordered dependencies and duplicate occurrence. Resolve phi
    inputs separately to break loop cycles. SSA IDs never collide with
    typed constants. Compare the complete token multiset and the schedule
    after excluding only pure operations. All reads, writes, controls and
    other intrinsics keep their order.
    """
    pure = {"binary", "compare", "select", "cast", "extract", "gep",
            "dx.op.unary.f32", "dx.op.tertiary.f32", "dx.op.binary.i32", "dx.op.binary.f32"}
    interned = {}

    def token(label):
        return interned.setdefault(label, len(interned))

    def normalize(ops):
        values, occurrences = {}, Counter()
        sequence, ordered, pending = [], [], []

        def operands(o):
            require(all(type(arg) != int or arg in values for arg in o.args), "missing SSA dependency")
            return tuple(values[arg] if type(arg) == int else arg for arg in o.args)

        for op in ops:
            if op.name == "phi":
                args = ()
                pending.append(op)
            else:
                args = operands(op)
            key = token((op.block, op.name, op.traits, args, op.result is not None))
            t = token(("id", key, occurrences[key]))
            occurrences[key] += 1
            if op.result is not None:
                require(op.result not in values, "duplicate SSA definition")
                values[op.result] = t
            sequence.append(t)
            if op.name not in pure:
                ordered.append(t)
        return sequence, ordered, [(values[o.result], operands(o)) for o in pending]

    a, effects_a, phi_a = normalize(left)
    b, effects_b, phi_b = normalize(right)
    require(Counter(a) == Counter(b), "changed read, operation, block or dependency")
    require(phi_a == phi_b and effects_a == effects_b, "changed phi edge or operation order")
    return "same" if a == b else "local scalar rescheduling"


def prove(old, new, before, after, prior, k):
    abi, control = module(before, old, 0)
    revised, trial = module(after, new, k)
    require(abi == revised, "unexplained metadata, signature, resource or feature change")
    sites, left = table_tokens(control, old, old, 0)
    actual, right = table_tokens(trial, new, old, k)
    site_check(sites, prior)
    require(sites == actual, "indexed read association or loop site mismatch")
    schedule = ordered_compare(left, right)
    return dict(head=k, sites=sum(s["sites"] for s in sites[:k]),
                loop_sites=sum(s["loop_sites"] for s in sites[:k]),
                raw_views=sites[:k], indexed_retained=new["indexed"],
                root=[old["root"], new["root"]], width=[old["width"], new["width"]],
                stage=old["stage"], schedule=schedule, control_ops=len(control),
                trial_ops=len(trial), residual_ops=len(left))


def settings(old, new):
    expected = old.decode("ascii").splitlines()
    trial = new.decode("ascii").splitlines()
    require(not any(r.startswith(("LARP_HOT_TABLES=", "LARP_MESH_BIND=")) for r in expected)
            and sorted(expected + [SWITCH]) == sorted(trial), "wrong device limits or switches")


def manifest(data, sources):
    reader = csv.DictReader(data.decode("ascii").splitlines(), delimiter="\t")
    require(reader.fieldnames == ("source form stage module root width indexed bundle packed "
                                  "table views cbvs root_srvs root_uavs rows").split(), "wrong schema")
    result = {}
    for row in reader:
        require(None not in row, "extra metadata field")
        m = seen.decode(row)
        key, form = m["source"][:16], m["form"]
        require(key in sources and sources[key]["blake3"] == m["source"]
                and sources[key]["stage"] == seen.STAGES[m["stage"]]
                and (key, form) not in result, "wrong or repeated source")
        result[key, form] = m
    expected = {(h, form) for h, s in sources.items()
                for form in (("base", "quad") if s["stage"] == "pixel" else ("base",))}
    require(result.keys() == expected, "incomplete or unexpected metadata")
    return result


def summary(changes, selection, control):
    # Count occurrences for each source form only once. Event timing is
    # prior diagnostic context, never multiplied by static read counts.
    by_stage = {}
    for (h, form), item in changes.items():
        counts = by_stage.setdefault(f"{item['stage']}.{form}", Counter())
        counts["modules"] += 1
        for key in ("head", "sites", "loop_sites"):
            counts[key] += item[key]
        counts["root_delta"] += item["root"][1] - item["root"][0]
    events = []
    for e in selection["events"]:
        if not e["matched"] or e["known_replacement"]:
            continue
        variants = ("base", "quad") if e["stages"][-1] == "pixel" else ("base",)
        arms = {}
        for form in variants:
            keys = [(h, form if stage == "pixel" else "base") for h, stage in zip(e["ids"], e["stages"])]
            roots = [changes[key]["root"][1] if key in changes
                     else control[key[0]][key[1]]["root"] for key in keys]
            require(sum(roots) <= 64, "combined root cap exceeded")
            arms[form] = dict(root=roots, **{
                field: sum(changes[x][field] for x in keys if x in changes)
                for field in ("head", "sites", "loop_sites")})
        events.append(dict(ids=e["ids"], diagnostic_ms_per_frame=e["balanced_ms_per_frame"],
                           both=all(v["head"] > 0 for v in arms.values()), variants=arms))
    return dict(changed_modules=len(changes), unchanged_modules=sum(len(m) for m in control.values())-len(changes),
                changed_sources=len(set(h for h, form in changes)),
                schedules=dict(Counter(m["schedule"] for m in changes.values())),
                by_stage=by_stage, matched_nonreplacement=len(events),
                touched_all_forms=sum(e["both"] for e in events)), events


def audit(root, folder):
    from blake3 import blake3

    pins = {name: seen.checked(root/name, sha) for name, sha in seen.PINS.items()}
    control = json.loads(seen.checked(root/"layout-audit-01.json", CONTROL_PROOF))["programs"]
    selection = json.loads(pins["selection.json"])
    trial = {name: (folder/name).read_bytes() for name in ("settings.txt", "layout.tsv", "declined.txt")}
    trial["log"] = folder.with_name(folder.name + ".log").read_bytes()
    text = trial["log"].decode()
    joint.sdk_log(text, "observed_bindings")
    require(not trial["declined.txt"] and text.splitlines().count(
        "observed bindings sources=137 validated=208") == 1, "declined or partial export")
    settings(pins["adaptive-01/settings.txt"], trial["settings.txt"])
    a = manifest(pins["adaptive-01/layout.tsv"], selection["sources"])
    b = manifest(trial["layout.tsv"], selection["sources"])
    expected = {f"{h}.{form}.dxil" for h, form in a}
    for directory in (root/"adaptive-01", folder):
        require({f.name for f in directory.glob("*.dxil")} == expected, "wrong shader inventory")
    changes = {}
    for key, old in a.items():
        new = b[key]
        name = ".".join(key) + ".dxil"
        k = transition(old, new)
        before = joint.read(root/"adaptive-01"/name)
        after = joint.read(folder/name)
        prior = control[key[0]][key[1]]
        require(blake3(before).hexdigest() == old["module"] == prior["module_blake3"]
                and sha256(before).hexdigest() == prior["module_sha256"]
                and blake3(after).hexdigest() == new["module"], "wrong module hash")
        if not k:
            require(before == after, "changed unselected bytes")
            continue
        try:
            proof = prove(old, new, before, after, prior, k)
        except ValueError as e:
            raise ValueError(f"{name} {e}") from e
        changes[key] = dict(**proof, adaptive_sha256=prior["module_sha256"],
                            trial_sha256=sha256(after).hexdigest(), trial_blake3=new["module"])
    stats, events = summary(changes, selection, control)
    return dict(schema="puffin-hot-tables-v1", control=seen.PINS, control_proof=CONTROL_PROOF,
                inputs={key: sha256(blob).hexdigest() for key, blob in trial.items()},
                summary=stats, ranked=events, changes={".".join(k): v for k, v in changes.items()})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("observed", type=Path)
    parser.add_argument("trial", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    proof = audit(args.observed, args.trial)
    data = (json.dumps(proof, indent=2, sort_keys=True, allow_nan=False) + "\n").encode()
    if args.out:
        with args.out.open("xb") as stream:
            stream.write(data)
        print(json.dumps(proof["summary"], sort_keys=True))
        print("SHA-256", sha256(data).hexdigest())
    else:
        sys.stdout.buffer.write(data)
