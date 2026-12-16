"""Offline root layout census for render06.B and the frozen drawn graphics set.

    python -IB scripts/translation_root_families.py $HOME/PuffinLab

The unit is a distinct previously drawn PSO key. A pair is an unordered
combination of two different keys, with no claim about adjacency, bind
count, equal arguments, setter savings or cost. The model uses ordinary
VSH5 entries and exact sampler bits. Guest store classification, replaced
and lean programs, final IA exceptions and driver retries require separate
host evidence. No device, cache generation, game or file output.

Frozen inputs are seed/cache/pipelines, seed-catalog.tsv and
variants/render06/cache-B/shaders. On 16 December the build-key probe
resolved 1,603 of 1,630 shader/form requests and all required stages for
1,423 of 1,453 graphics keys. Mesh families fell from 262 to 180 and
vertex families from 271 to 200 just by sorting each stage's original
CBV, SRV and UAV register groups. The 748 keys in merged families can
still have different argument values. The stored set has no temporal
order. Cross-group sorting exposed no additional equal-width matches.
Padded widths alone project another 43 fewer layouts with the same presence
of b0 and at most 64 joint DWORDs. No such padding occurs in the trial.
"""
import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass, replace
import json
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_history_audit as history
import translation_indexed_srvs as cache
from translation_history_audit import b3, require

# shader_cache::build in the frozen render06.B source/settings scope.
# BLAKE3 over normalized sources() and shader_cache.rs in order, then
# little-endian <IIIBIIB> (2**20, 999999, 606782, 1, 32, 0, 1), followed
# by SWITCHES as name=value\0 (plan.json B or empty), then u32 32767.
# Distinct from the manifest's settings-only translation field. Pin the
# complete ordered lookup result too, including misses. Never probe other
# builds, strip settings, replacement ABIs or alternate rule digests.
BUILD = bytes.fromhex("bf117d2f25623a674202e113a373039e1f4b8440b142894b06ee4b5db030b41b")
COVERAGE = "ba0a085db80ceabd496e3b995b0f96d0f4ae302e8f64c47d43cee6d91d09167c"
INDEX = 6 + 0x10C
SYSTEM = {253, 254, 255}
ROOT_KINDS = ("cbv", "srv", "uav")


@dataclass(frozen=True)
class Entry:
    key: str
    first: str
    inputs: bool
    shaders: tuple  # (source short digest, quad) in producer, pixel order


@dataclass(frozen=True, order=True)
class Param:
    # Kind encodes root vs table and register space. t252 and bounded
    # root UAV tables sort with the root views of their original group.
    vis: str
    kind: str
    reg: int
    count: int = 1
    bounds: bool = False

    def cost(self):
        if self.kind == "constants":
            return self.count
        return 2 if self.kind in ROOT_KINDS else 1


@dataclass(frozen=True)
class Stage:
    name: str
    width: int
    samplers: tuple = ()
    cbv: tuple = ()
    srv: tuple = ()
    uav: tuple = ()
    suffix: tuple = ()


@dataclass(frozen=True)
class Layout:
    flags: tuple
    samplers: tuple
    params: tuple
    # Flat sequence of original logical binding visits. System aliases
    # appear at every stage that consumes them, including earlier slots.
    visits: tuple
    # Half-open ranges actually emitted by each stage's three root groups.
    groups: tuple

    def key(self):
        return self.flags, self.samplers, self.params


def promoted(name, words, tables, bundle, samplers, uavs):
    """Follow physical indexed suffixes. A metadata bundle is not always bound."""
    require(bundle <= len(tables), "oversized bundle")
    count = bundle if bundle >= 2 else 0
    indexed = [w for w in words if w[2] == INDEX]
    require(all(a[0] < b[0] for a, b in zip(tables, tables[1:])), "unordered table registers")
    if indexed:
        start = len(words) - len(indexed)
        require(start > 0 and words[start:] == tuple(indexed), "not an indexed suffix")
        flags = indexed[0][3] & ~255
        head, keep = flags >> 9, flags & 256
        require(head <= min(4, len(tables) - count) and (not keep or count)
                and head + len(indexed) == len(tables) - (count if keep else 0),
                "bad indexed table split")
        require(all(row[0] == n and row[3] == 11 for n, row in enumerate(tables[:head])),
                "bad fixed raw prefix")
        for i, (word, (reg, slot, _, shape)) in enumerate(zip(indexed, tables[head:])):
            require(word == (words[start-1][0] + i + 1, slot, INDEX, reg | flags)
                    and shape & 127 in {1, 2, 4, 5, 6, 7, 10, 11}
                    and (shape & 127 != 11 or (shape == 11 and reg < 16)),
                    "wrong physical index word")
    else:
        head = len(tables) - count
    spans = [(t,) for t in tables[:head]]
    tail = tables[head + len(indexed):]
    if tail:
        spans.append(tail)
    result = []
    for span in spans:
        length = span[-1][0] - span[0][0] + 1
        require(1 <= length <= 255, "invalid SRV range")
        result.append(Param(name, "table_srv", span[0][0], length,
                            any(s & 127 in (10, 11) for _, _, _, s in span)))
    for reg, _, _, n in samplers:
        require(0 < n <= 255, "empty sampler range")
        result.append(Param(name, "table_sampler", reg, n))
    if uavs:
        registers = [x[0] for x in uavs]
        lo, hi = min(registers), max(registers)
        require(hi - lo < 255 and len(set(registers)) == len(registers), "bad UAV range")
        result.append(Param(name, "table_uav", lo, hi - lo + 1,
                            any(s & 63 in (10, 11) for _, _, _, s in uavs)))
    return tuple(result)


def decode(data, key):
    checked = cache.verify(data, key)
    r = cache.Reader(data[:-32])
    r.take(8)
    r.blob()
    words = r.quads()
    r.skip(4)
    samplers = tuple(struct.iter_unpack("<10I", r.take(40 * r.word())))
    cbv, srv, uav = (tuple(r.blob()) for _ in range(3))
    for group in (cbv, srv, uav):
        require(len(set(group)) == len(group), "duplicate root register")
    r.skip(5)
    r.skip(2)
    r.take(12)
    r.skip(4)
    r.skip(2)
    r.skip(3)
    r.quads()
    suffix = promoted(checked.stage, words, r.quads(), r.word(), r.quads(), r.quads())
    r.take(8)
    width = cache.padded(words[-1][0] + 1) if words else 0
    require(not r.remaining and width <= 64 and words == checked.users, "invalid stage extent")
    return Stage(checked.stage, width, samplers, cbv, srv, uav, suffix)


def layout(stages, inputs):
    require(len(stages) in (1, 2) and stages[0].name in ("vs", "ms")
            and (len(stages) == 1 or stages[1].name == "ps"), "wrong graphics stages")
    shared = SYSTEM.intersection(*(s.srv for s in stages)) if len(stages) == 2 else set()
    flags = (stages[0].name, len(stages) == 2, bool(inputs and stages[0].name == "vs"))
    params, visits, groups, static = [], [], [], []
    slots = {}

    def append(p):
        visits.append(len(params))
        params.append(p)

    for s in stages:
        if s.samplers:
            static.append((s.name, s.samplers))
        if s.width:
            require(0 < s.width <= 64 and s.width % 4 == 0, "bad root width")
            append(Param(s.name, "constants", 0, s.width))
        for kind in ROOT_KINDS:
            first = len(params)
            for reg in getattr(s, kind):
                name, vis = kind, s.name
                if kind == "srv" and reg in shared:
                    if reg in slots:
                        visits.append(slots[reg])
                        continue
                    slots[reg] = len(params)
                    vis = "all"
                if kind == "srv" and reg == 252:
                    name = "root_table_srv"
                if kind == "uav" and not 248 <= reg <= 254:
                    name = "root_table_uav"
                append(Param(vis, name, reg))
            if len(params) > first:
                groups.append((first, len(params)))
        for p in s.suffix:
            append(p)
    require(len(set(params)) == len(params) and sum(p.cost() for p in params) <= 64,
            "ambiguous or oversized ordinary layout")
    return Layout(flags, tuple(static), tuple(params), tuple(visits), tuple(groups))


def reordered(before):
    order = list(range(len(before.params)))
    for start, end in before.groups:
        order[start:end] = sorted(order[start:end], key=lambda i: before.params[i].reg)
    new = {old: i for i, old in enumerate(order)}
    return replace(before, params=tuple(before.params[i] for i in order),
                   visits=tuple(new[i] for i in before.visits))


def verify(before, after):
    """Check a proposed passive mapping without trusting its permutation."""
    require((before.flags, before.samplers, before.groups) ==
            (after.flags, after.samplers, after.groups), "changed root flags, samplers or groups")
    n = len(before.params)
    require(len(after.params) == n and len(after.visits) == len(before.visits)
            and set(before.visits) == set(after.visits) == set(range(n)), "incomplete references")
    moved = set()
    for start, end in before.groups:
        require(0 <= start < end <= n and moved.isdisjoint(range(start, end)), "overlapping ranges")
        moved.update(range(start, end))
        require(Counter(before.params[start:end]) == Counter(after.params[start:end])
                and all(after.params[i].reg < after.params[i+1].reg for i in range(start, end-1)),
                "incorrect register order or group membership")
    require(all(i in moved or p == after.params[i] for i, p in enumerate(before.params)),
            "changed non-root parameters")
    for old, new in zip(before.visits, after.visits):
        require(before.params[old] == after.params[new], "changed binding or alias")


def inputs(data):
    seen = set()
    has = False
    while data:
        require(len(data) >= 8, "truncated subobject")
        kind, size = struct.unpack_from("<II", data)
        require(kind not in seen and 0 < size <= len(data)-8, "invalid subobject")
        seen.add(kind)
        if kind == 12:
            require(size >= 4, "short input layout")
            has = struct.unpack_from("<I", data, 8)[0] != 0
        data = data[8+size:]
    return has


def entries(folder, catalog):
    history.plain(catalog)
    require(history.v.digest(catalog) == history.PINS["catalog"], "untrusted catalog")
    with catalog.open(encoding="ascii") as f:
        rows, footer = history.anticipation.catalog(iter(f))
    keys = {r.index: r.key for r in rows}
    requested = (folder / "drawn-pipelines.txt").read_text(encoding="ascii").splitlines()
    drawn = set(requested)
    require(len(drawn) == len(requested) == footer["draws"], "invalid drawn-key set")
    selected = {}
    count = 0
    for i, record in enumerate(history.streams.records(folder / "created-pipelines.bin", b"VICPSOS1")):
        count += 1
        if i not in keys:
            continue
        key = keys[i]
        choices = (key, history.quad(key))
        if drawn.isdisjoint(choices):
            continue
        history.streams.pair(record)
        end = 1 + 9 * record[0]
        stages = dict(struct.iter_unpack("<BQ", record[1:end]))
        require(stages.keys() in ({0}, {0, 1}, {7}, {7, 1}) and record[end],
                "unexpected drawn pipeline")
        for quad, ident in enumerate(choices):
            if ident in drawn:
                require(ident not in selected and (not quad or 1 in stages),
                        "ambiguous key or synthetic quad stage")
                seq = tuple((f"{stages[k]:016x}", k == 1 and bool(quad))
                            for k in (7, 0, 1) if k in stages)
                selected[ident] = Entry(ident, "ms" if 7 in stages else "vs",
                                        inputs(record[end+1:]), seq)
    require(count == footer["records"] and selected.keys() == drawn,
            "drawn ledger does not resolve exactly")
    return list(selected.values())


def cache_key(source, quad):
    name = b"shader-quad-mask.dxil" if quad else b"shader.dxil"
    # CacheKey::for_version, Wave32, diagnostics off, no per-source rule.
    return b3(name + b"\0" + struct.pack("<I", 2) + BUILD + b"\1\0" + bytes(32) + source).digest()


def stages(folder, directory, selected):
    target = {item for e in selected for item in e.shaders}
    wanted = {s for s, _ in target}
    found, hashes, names = {}, {}, set()
    history.root(directory)
    for source in history.streams.records(folder / "created-shaders.bin", b"VICPSHD1"):
        name = b3(source).hexdigest()[:16]
        require(name not in names and source.startswith(b"DXBC"), "ambiguous shader source")
        names.add(name)
        if name not in wanted:
            continue
        for quad in (False, True):
            item = (name, quad)
            if item not in target:
                continue
            key = cache_key(source, quad)
            path = directory / key.hex()[:2] / key.hex()[2:]
            if not path.exists():
                continue
            history.plain(path.parent, True)
            require(32 < history.plain(path) <= cache.MAX_ENTRY, "invalid cache size")
            raw = path.read_bytes()
            found[item] = decode(raw, key)
            hashes[item] = raw[-32:]
    require(wanted <= names, "missing creation source")
    h = b3()
    for item in sorted(target):
        name, quad = item
        h.update(bytes.fromhex(name) + bytes([quad]) + hashes.get(item, bytes(32)))
    require(h.hexdigest() == COVERAGE, "wrong render06.B cache or changed set of misses")
    return found, len(target)


def variants(before):
    trial = reordered(before)
    verify(before, trial)
    # The unconstrained sort and width projection are diagnostic
    # equivalence classes only. Neither changes the remap above.
    ordered = tuple(sorted(before.params))
    ignore_width = tuple(replace(p, count=0) if p.kind == "constants" else p for p in ordered)
    return {"original": before, "stage_groups": trial, "global_order": replace(before, params=ordered),
            "global_order_ignore_width": replace(before, params=ignore_width)}


def summarize(rows):
    before = [layout(st, ia) for ia, st in rows]
    variants_by_root = [variants(prev) for prev in before]
    trials = [group["stage_groups"] for group in variants_by_root]
    summary = {}
    for mode in variants_by_root[0] if before else ():
        bins = defaultdict(list)
        for j, group in enumerate(variants_by_root):
            bins[group[mode].key()].append(j)
        # A width-only envelope is usable in the model only if a joint
        # signature with the per-stage maxima would still fit 64 DWORDs.
        if mode == "global_order_ignore_width":
            for (_, _, params), members in bins.items():
                maxima = {}
                for j in members:
                    for p in before[j].params:
                        if p.kind == "constants":
                            maxima[p.vis] = max(maxima.get(p.vis, 0), p.count)
                require(sum(p.cost() for p in params) + sum(maxima.values()) <= 64,
                        "hypothetical envelope exceeds root budget")
        sizes = [len(g) for g in bins.values()]
        combined = [g for g in bins.values() if len({before[j].key() for j in g}) > 1]
        summary[mode] = dict(layouts=len(bins), unordered_pairs=sum(n*(n-1)//2 for n in sizes),
                             largest=max(sizes), merged_layouts=len(combined),
                             rows_in_merged_layouts=sum(map(len, combined)))
    changed = [sum(a != b for a, b in zip(old.params, new.params))
               for old, new in zip(before, trials)]
    return dict(matched=len(before), reordered=sum(bool(n) for n in changed),
                parameters_moved=sum(changed),
                alias_visits=sum(len(shape.visits)-len(shape.params) for shape in before),
                layouts=summary)


def report(lab):
    seed = lab / "seed" / "cache"
    history.root(seed)
    history.ledger(seed)
    folder = seed / "pipelines"
    selected = entries(folder, lab / "seed-catalog.tsv")
    cache_dir = lab / "variants" / "render06" / "cache-B" / "shaders"
    shaders, requested = stages(folder, cache_dir, selected)
    result = {}
    for name in ("ms", "vs"):
        cohort = [e for e in selected if e.first == name]
        matched = []
        for e in cohort:
            if all(k in shaders for k in e.shaders):
                parts = tuple(shaders[k] for k in e.shaders)
                require(parts[0].name == name, "producer cache stage mismatch")
                matched.append((e.inputs, parts))
        result[name] = dict(drawn=len(cohort), excluded=len(cohort)-len(matched),
                            **summarize(matched))
    totals = {arm: {k: sum(r["layouts"][arm][k] for r in result.values())
                    for k in ("layouts", "unordered_pairs", "rows_in_merged_layouts")}
              for arm in result["ms"]["layouts"]}
    return dict(scope="distinct drawn graphics keys, modeled ordinary root signatures",
                seed=history.PINS["history"], catalog=history.PINS["catalog"],
                build=BUILD.hex(), cache_coverage=COVERAGE, drawn=len(selected),
                queried=requested, resolved=len(shaders), graphics=result, totals=totals,
                limitations=[
                    "No draw order, occurrence weights, neighboring transitions or resolved arguments.",
                    "Excludes a PSO if either ordinary stage is missing under the frozen zero-rule key.",
                    "No driver selection, lean retry, replacement, supplemental PSO or final rectangle IA proof.",
                    "Store-dependent data volatility is omitted. This can merge distinct actual roots.",
                    "Stage-group remap is modeled. No executed setter, timing or device equivalence claim.",
                    "Global sorting and padded width merging are hypothetical only.",
                ])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("lab", type=Path)
    args = parser.parse_args()
    print(json.dumps(report(args.lab.resolve(strict=True)), indent=2, sort_keys=True))
