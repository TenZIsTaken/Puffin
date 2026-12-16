"""Static per-bind costs for recorded graphics pairs, without executing a title.

Model one fresh, unmasked direct triangle bind per state or per distinct pair.
The ledgers contain no command type, invocation count or value-change history.
Only the original VSH5 interfaces are observed. All alternatives are estimates.
"""
import argparse
from collections import Counter
from dataclasses import dataclass
import json
from pathlib import Path
import re
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_history_audit as history
import translation_indexed_srvs as abi
import translation_link_candidates as streams
import translation_wave_work as frozen
from translation_variants import HISTORY, digest, fingerprint, require

RETIRED_SOURCE = "e89f8c7c1270a274099626b1b41221834e96fbb432abf3bd9aa590c1159cb8fc"
PROFILE = "d60a617a40733ff368cdb580240ede0d2197b76a70d08c4a6a94339c480d3dee"
# Pin both positive and negative lookups. Losing a formerly classified shader
# must not silently narrow the comparison population.
DRAWN_KEYS = "89861fefe7adabcd6bc9ccf1de7e149fce2cdf8af3bce752e5c6ff782a9768c5"
CREATED_KEYS = "f22944f7b56e84b7c6fcd9d6304ed9ea324a45f5e62475368ec7560e5198c42a"


@dataclass(frozen=True)
class State:
    stage: str
    first: str
    pixel: str
    topology: int


@dataclass(frozen=True)
class Stage:
    layout: abi.Layout
    views: int              # Root descriptors only, cost two DWORDs each.
    fixed_tables: int       # Includes SLOT_TABLES, UAV tables and samplers.
    shared: frozenset       # System SRVs that can share one root parameter.
    linked: bool
    cbvs: tuple = ()        # Only promotions with a root descriptor in this ABI.
    srvs: tuple = ()
    scratch_tables: int = 0
    sampler_tables: int = 0


def state(body):
    streams.pair(body)  # Strict stage and graphics flag checks, including duplicates.
    end = 1 + 9 * body[0]
    stages = dict(struct.iter_unpack("<BQ", body[1:end]))
    require(body[end] and stages.keys() in ({0}, {7}, {0, 1}, {7, 1}), "invalid graphics stages")
    cursor = end + 1
    topology = None
    while cursor < len(body):
        require(cursor + 8 <= len(body), "truncated subobject")
        tag, n = struct.unpack_from("<II", body, cursor)
        cursor += 8
        require(0 < n <= len(body) - cursor, "invalid extent")
        if tag == 14:
            require(n == 4 and topology is None, "ambiguous topology")
            topology, = struct.unpack_from("<I", body, cursor)
        cursor += n
    require(topology is not None, "missing topology")
    producer = 7 if 7 in stages else 0
    return State("ms" if producer == 7 else "vs", f"{stages[producer]:016x}",
                 f"{stages[1]:016x}" if 1 in stages else "", topology)


def records(seed, catalog):
    history.ledger(seed)
    require(digest(catalog) == history.PINS["catalog"], "untrusted catalog")
    with catalog.open(encoding="ascii") as source:
        rows, counts = history.anticipation.catalog(iter(source))
    folder = seed / "pipelines"
    drawn, masks = ((folder / k).read_text(encoding="ascii").splitlines() for k in HISTORY[2:])
    selected = {row.index: row for row in rows}
    entries = {}
    n = 0
    for i, raw in enumerate(streams.records(folder / HISTORY[0], b"VICPSOS1")):
        n += 1
        if i in selected:
            entries[selected[i].key] = state(raw)
        else:
            streams.pair(raw)
            require(len(raw) == 11 and raw[:2] == bytes((1, 5)) and not raw[-1],
                    "unexpected unlisted record")
    known = {row.key for row in rows if row.known}
    masked = {history.quad(k) for k in masks}
    require(counts == dict(records=n, keys=len(entries), draws=len(drawn), masks=len(masks))
            and known <= entries.keys() and set(masks) <= known and not masked.intersection(entries)
            and len(masked) == len(masks) and len(set(drawn)) == len(drawn)
            and set(drawn) == known | masked, "ambiguous drawn/quad or creation history")
    return entries, known, counts


def decode(record, key, raw):
    layout = abi.verify(record, key)
    r = abi.Reader(record[:-32])
    r.take(8)
    code = r.blob()
    r.quads()
    r.skip(4)
    r.skip(10)
    cbv, srv, uav = (bytes(r.blob()) for _ in range(3))
    require(all(len(set(v)) == len(v) for v in (cbv, srv, uav)), "duplicate root register")
    # HostPipeline::build tables every guest UAV and the scratch list SRV.
    # The positions, ray counts and fault slots u248..u254 stay descriptors.
    tabled = srv.count(abi.SLOT_TABLES) + sum(not 248 <= u <= 254 for u in uav)
    views = len(cbv) + len(srv) + len(uav) - tabled
    require(layout.views == 2 * views + tabled, "unknown root slot classification")
    r.skip(5)
    r.skip(2)
    r.take(12)
    r.skip(4)
    r.skip(2)
    promoted = tuple(struct.iter_unpack("<3I", r.take(12 * r.word())))
    raw_views = r.quads()
    for entries in (promoted, raw_views):
        require(len({e[0] for e in entries}) == len(entries)
                and all(128 <= e[0] < 248 and e[1] < 256 for e in entries),
                "invalid promoted register")
    r.quads()
    r.word()
    samplers = r.skip(4)
    linked = layout.stage == "ms" and streams.outputs(raw) > streams.outputs(code)
    return Stage(layout, views, tabled + layout.other_tables, frozenset(srv) & {253, 254, 255}, linked,
                 tuple(row for row in promoted if row[0] in cbv),
                 tuple(row for row in raw_views if row[0] in srv), srv.count(abi.SLOT_TABLES), samplers)


def cache_key(raw, name):
    # Same compiler and one independently identified nonzero rule as stats01.
    # Missing ordinary keys, including all other rules, stay unclassified.
    rules = history.b3(struct.pack("<QQ", 12, 7)).digest() if name == "1cd9bc634417a981" else bytes(32)
    return history.b3(b"shader.dxil\0" + struct.pack("<I", 2) + frozen.COMPILER
                      + bytes((1, 0)) + rules + raw).digest()


def interfaces(seed, wanted):
    found = {}
    proof = history.b3()
    for raw in streams.records(seed / "pipelines" / HISTORY[1], b"VICPSHD1"):
        name = history.b3(raw).hexdigest()[:16]
        if name not in wanted:
            continue
        require(name not in found and raw.startswith(b"DXBC"), "ambiguous or corrupt shader")
        key = cache_key(raw, name)
        path = seed / "shaders" / key.hex()[:2] / key.hex()[2:]
        proof.update(key)
        try:
            size = history.plain(path)
        except FileNotFoundError:
            found[name] = None
            proof.update(b"\0")
            continue
        require(36 < size <= abi.MAX_ENTRY, "unsupported VSH5 size")
        payload = path.read_bytes()
        found[name] = decode(payload, key, raw)
        proof.update(b"\1" + payload[-32:])
    require(found.keys() == wanted, "missing source")
    return found, proof.hexdigest()


def supported(layout):
    tags = [r[2] for r in layout.users]
    # Restrict this model to the simple NVIDIA graphics dialect in the seed.
    if (tags.count(abi.USER_ZERO) != 1 or tags.count(abi.PROMOTED_SHIFTS) > 1
            or any(slot or word for _, slot, tag, word in layout.users if tag == abi.USER_ZERO)
            or set(tags) - {0, 2, abi.USER_ZERO, abi.PROMOTED_SHIFTS}):
        return False
    for reg, _, _, encoded in layout.tables:
        if abi.kind(encoded) == "unknown" or (encoded == 11 and reg >= 16):
            return False
    shifts = layout.root_shifts + layout.uav_shifts + tuple(15 - t[0] for t in layout.tables if t[3] == 11)
    return not shifts or (abi.PROMOTED_SHIFTS in tags and len(set(shifts)) == len(shifts)
                          and min(shifts) >= 0 and max(shifts) < 16)


def project(layout, policy):
    last, _, _ = layout.dimensions(policy != "original")
    original = layout.dimensions(False)[1]
    n = len(layout.tables)
    singles = len(layout.singles)
    bundle = int(n != singles)
    moved = 0
    if policy == "full":
        moved = n
    elif policy == "adaptive":
        # The complete table list is attempted before the single-table prefix.
        if abi.padded(last + n) <= min(64, original + singles + bundle):
            moved = n
        elif bundle and abi.padded(last + singles) <= min(64, original + singles):
            moved = singles
    else:
        require(policy == "original", "unknown projection")
    return abi.padded(last + moved), moved, max(0, singles - moved), int(bundle and moved < n)


def cost(stages, policy, binding):
    """One fresh full bind. No argument elision across consecutive draws."""
    require(binding in {"separate", "combined", "cbv"}, "unknown binding")
    first, ps = stages
    plans = [project(s.layout, policy) for s in stages]
    widths, indices, singles, bundles = zip(*plans)
    words = sum(widths)
    shared = len(first.shared & ps.shared)
    views = first.views + ps.views - shared
    tables = first.fixed_tables + ps.fixed_tables + sum(singles) + sum(bundles)
    cbv = int(binding == "cbv")
    constants = (2 if binding == "separate" else 1) if not cbv else 0
    root = 2 * (views + cbv) + tables + (0 if cbv else words)
    if words > 64 or root > 64 or not all(widths):
        return None
    return dict(root_dwords=root, fresh_setters=views + cbv + tables + constants,
                views=views + cbv, shared_system_srvs=shared, tables=tables,
                promoted_srv_singles=sum(singles), promoted_srv_bundles=sum(bundles),
                promoted_srv_indices=sum(indices), constant_blocks=constants,
                inline_dwords=0 if cbv else words, b0_dwords=words,
                record_payload_bytes=cbv * words * 4, record_stride_bytes=cbv * 256)


ARMS = {
    "original": ("original", "separate"),
    "original_combined": ("original", "combined"),
    "original_cbv": ("original", "cbv"),
    "adaptive": ("adaptive", "separate"),
    "adaptive_combined": ("adaptive", "combined"),
    "adaptive_cbv": ("adaptive", "cbv"),
    "full_combined": ("full", "combined"),
    "full_cbv": ("full", "cbv"),
}


def classify(row, data, replacements):
    if not row.pixel:
        return "single_stage"
    if row.first in replacements or row.pixel in replacements:
        return "possible_replacement"
    if row.topology != 3:
        return "non_triangle"
    stages = data[row.first], data[row.pixel]
    if None in stages:
        return "unknown_ordinary_key"
    require(tuple(s.layout.stage for s in stages) == (row.stage, "ps"), "mismatched shader stage")
    if stages[0].linked:
        return "required_mesh_link"
    if any(not s.layout.users for s in stages):
        return "missing_b0"
    if any(not supported(s.layout) for s in stages):
        return "unsupported_interface"
    if cost(stages, "original", "separate") is None:
        return "original_over_budget"
    return stages


def estimate(stages):
    result = {}
    for name, (policy, binding) in ARMS.items():
        current = cost(stages, policy, binding)
        # Keep exactly the same population and fallback. Never average only
        # the pairs that fit the expanded all-index payload.
        fallback = current is None
        if fallback:
            require(policy == "full", "unexpected root or b0 overflow")
            current = cost(stages, "adaptive", binding)
        result[name] = dict(current, full_budget_fallbacks=int(fallback))
    return result


def remaining(stages):
    """View and fixed-table census. Selector overlap does not prove equal live addresses."""
    first, ps = stages
    sys = len(first.shared | ps.shared)
    views = first.views + ps.views - len(first.shared & ps.shared)
    cbvs, srvs = (len(a) + len(b) for a, b in ((first.cbvs, ps.cbvs), (first.srvs, ps.srvs)))
    scratch = first.scratch_tables + ps.scratch_tables
    samplers = first.sampler_tables + ps.sampler_tables
    uavs = first.fixed_tables + ps.fixed_tables - scratch - samplers
    require(views >= cbvs + srvs + sys and uavs >= 0, "inconsistent view split")
    return dict(promoted_cbvs=cbvs, promoted_srvs=srvs, system_srvs=sys,
                other_views=views - cbvs - srvs - sys, scratch_tables=scratch,
                sampler_tables=samplers, uav_tables=uavs,
                identical_cbv_plans=len(set(first.cbvs) & set(ps.cbvs)),
                identical_srv_plans=len(set(first.srvs) & set(ps.srvs)))


def srv_pressure(stages, cbv):
    """Space only for a future SRV experiment. No proof a view can be reused.

    Append (host descriptor index, aligned byte offset) to each adaptive
    block for every promoted root SRV. Preserve original rounded widths.
    """
    added = sum(abi.padded(2 * len(s.srvs)) for s in stages)
    views = sum(len(s.srvs) for s in stages)
    if not views:
        return dict(no_promoted_srv=1)
    if cbv["b0_dwords"] + added > 64:
        return dict(over_width=1)
    return dict(fits_width=1, views=views, extra_payload_bytes=added * 4)


def summarize(counts, data, replacements):
    reasons = Counter()
    fixed = Counter()
    pressure = Counter()
    states = {arm: Counter() for arm in ARMS}
    pairs = {arm: Counter() for arm in ARMS}
    shapes = {}
    for policy in ("original", "adaptive"):
        shapes[policy] = {name: set() for name in ("splits", "combined_widths", "pixels", "relocations")}
    for row, weight in counts.items():
        stages = classify(row, data, replacements)
        if isinstance(stages, str):
            reasons[stages] += weight
            continue
        fixed.update({k: weight * n for k, n in remaining(stages).items()})
        estimates = estimate(stages)
        pressure.update({k: weight * n for k, n in srv_pressure(stages, estimates["adaptive_cbv"]).items()})
        for name, model in estimates.items():
            states[name].update({k: weight * n for k, n in model.items()})
            pairs[name].update(model)
        for policy, sets in shapes.items():
            widths = tuple(project(s.layout, policy)[0] for s in stages)
            sets["splits"].add(widths)
            sets["combined_widths"].add(sum(widths))
            sets["pixels"].add(row.pixel)
            sets["relocations"].add((row.pixel, widths[0]))
    total = sum(counts.values())
    eligible = total - sum(reasons.values())
    require(eligible == states["original"]["constant_blocks"] // 2, "coverage accounting")
    return dict(base_states=total, excluded_states=reasons, modeled_states=eligible,
                modeled_pairs=pairs["original"]["constant_blocks"] // 2,
                b0_only={k: {n: len(s) for n, s in v.items()} for k, v in shapes.items()},
                per_state_sum=states, per_pair_sum=pairs, fixed_per_state_sum=fixed,
                hypothetical_srv_record_space=pressure)


def replacement_ids(lab):
    pack = history.inventory(lab / "probe/shader-replace")
    require(fingerprint(pack) == history.PINS["pack"], "wrong replacement set")
    # This installation still has retired files. Match the frozen loader's
    # exclusion by stem before enumerating possible replacements.
    path = lab / "probe-src/crates/larp-gpu/src/retired_shaders.rs"
    require(digest(path) == RETIRED_SOURCE, "unverified retired replacements")
    retired = set(re.findall(r'"([a-f0-9]{16}\.\w+)"', path.read_text(encoding="utf8")))
    active = {p[:-5] for p in pack if p.endswith(".dxil") and "/" not in p} - retired
    ids = {s.split(".")[0] for s in active}
    require(len(ids) == len(active) == history.PINS["usable"], "unexpected active pack")
    return ids


def analyze(lab, all_created=False):
    seed = lab / "seed/cache"
    entries, known, census = records(seed, lab / "seed-catalog.tsv")
    replacements = replacement_ids(lab)
    groups = {"drawn_base": Counter(entries[k] for k in known)}
    if all_created:
        groups["created_base"] = Counter(entries.values())
    wanted = {name for group in groups.values() for row in group
              for name in (row.first, row.pixel) if name}
    data, proof = interfaces(seed, wanted)
    require(proof == (CREATED_KEYS if all_created else DRAWN_KEYS), "changed shader coverage")
    coverage = {}
    for group, counts in groups.items():
        coverage[group] = {kind: summarize({r: n for r, n in counts.items() if r.stage == kind},
                                           data, replacements) for kind in ("ms", "vs")}
    # Use real pair identities only, never profile frames or GPU sample counts
    # as a surrogate for invocation counts or direct command classification.
    profile = lab / "runs/stats01/profile.json"
    require(digest(profile) == PROFILE, "stats01 profile changed")
    report = json.loads(profile.read_bytes())
    require(report["build"] == frozen.BUILD and report["segment"] == "route", "wrong profile")
    sample = {}
    for mark in report["heaviest"]:
        if m := re.fullmatch(r"draws: (?:mesh|vertex) ([0-9a-f]{16}) \+ pixel ([0-9a-f]{16})", mark):
            row, = [r for r in groups["drawn_base"] if (r.first, r.pixel) == m.groups()]
            stages = classify(row, data, replacements)
            sample["+".join(m.groups())] = (dict(excluded=stages) if isinstance(stages, str)
                                             else estimate(stages))
            if len(sample) == 5:
                break
    require(len(sample) == 5, "incomplete profile")
    return dict(score=False, scope="single fresh bind per base state or distinct pair, no frequency",
                compiler=frozen.COMPILER.hex(), history=history.PINS["history"], census=census,
                shaders_requested=len(data), unresolved=sum(v is None for v in data.values()),
                shader_key_coverage_blake3=proof, coverage=coverage, stats01_selected_pairs=sample)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("lab", type=Path)
    parser.add_argument("--all-created", action="store_true", help="also read all created base pairs")
    args = parser.parse_args()
    print(json.dumps(analyze(args.lab, args.all_created), indent=2, sort_keys=True))
