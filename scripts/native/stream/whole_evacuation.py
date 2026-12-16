"""Offline whole-page evacuation, without changing any live allocation.

Use the same arguments as retire_banks.py. Reconstruct the authenticated
high_water control. At each census separately try one complete source.
Prefer the largest page, then least occupied, then oldest. Require an
existing spare, <=50% source fill, <=32 MiB and <=48 source allocations.
Reserve largest first, on the oldest fitting page already above 50%
with more occupied bytes and higher density. Verify by a second interval
implementation. Temporary occupancy includes both versions in full.

A census is a geometry question. Reset after every attempt. Results are
neither cumulative nor a replay with concurrent migration. No page becomes
free from geometry alone. The archive lacks the runtime proof inputs in
admit(), prepared() and credit(). Those are synthetic contract checks only.
They cannot confer permission on live resources. Exact held Arc/Piece and
descriptor identities would have to replace the opaque generation IDs.
"""
import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import retire_banks as rb
from translation_stream_pairs import first_run
from translation_stream_replay import MIB, describe, require

UNIT = 65536
MAX_UNITS = 64*MIB//UNIT
MAX_MOVE = 32*MIB//UNIT
MAX_PIECES = 48
LOST = (1 << 64)-1


@dataclass(frozen=True, order=True)
class Span:
    start: int
    width: int
    key: int


@dataclass(frozen=True)
class Page:
    serial: int
    units: int
    spans: tuple[Span, ...]

    @property
    def used(self):
        return sum(s.width for s in self.spans)


@dataclass(frozen=True)
class Inventory:
    revision: int
    pages: tuple[Page, ...]

    def validate(self):
        require(0 < self.revision < LOST and len(self.pages) <= 256
                and sum(p.units for p in self.pages) <= 4096*MIB//UNIT, "invalid inventory")
        keys = set()
        prior = empty = 0
        for p in self.pages:
            require(prior < p.serial < 1 << 32 and 0 < p.units <= MAX_UNITS, "invalid page")
            prior = p.serial
            end = 0
            for s in p.spans:
                require(0 < s.key < LOST and s.key not in keys and 0 < s.width <= 16*MIB//UNIT
                        and end <= s.start <= p.units-s.width, "duplicate, overlap or out of bounds")
                end = s.start+s.width
                keys.add(s.key)
            empty += int(not p.spans)
        require(empty <= 1, "multiple spares")


@dataclass(frozen=True)
class Move:
    original: Span
    receiver: int
    start: int


@dataclass(frozen=True)
class Plan:
    source: int
    spare: int
    moves: tuple[Move, ...]


def select(inventory, groups=None):
    """First geometry fit, or first owner-checked fit if groups were supplied."""
    inventory.validate()
    spare = next((p.serial for p in inventory.pages if not p.spans), None)
    if spare is None:
        return None
    used = {p.serial: p.used for p in inventory.pages}
    masks = {}
    sources, targets = [], []
    for p in inventory.pages:
        size = used[p.serial]
        if size*2 > p.units:
            if size < p.units:
                targets.append(p)
                bits = (1 << p.units)-1
                for s in p.spans:
                    bits ^= ((1 << s.width)-1) << s.start
                masks[p.serial] = bits
        elif size and size <= MAX_MOVE and len(p.spans) <= MAX_PIECES:
            sources.append(p)
    for src in sorted(sources, key=lambda p: (-p.units, used[p.serial], p.serial)):
        total = used[src.serial]
        free = masks.copy()
        moves = []
        for s in sorted(src.spans, key=lambda r: (-r.width, r.key)):
            for dst in targets:
                n = used[dst.serial]
                if n <= total or n*src.units <= total*dst.units:
                    continue
                at = first_run(free[dst.serial], s.width)
                if at is not None:
                    free[dst.serial] ^= ((1 << s.width)-1) << at
                    moves.append(Move(s, dst.serial, at))
                    break
            else:
                break
        if len(moves) == len(src.spans):
            plan = Plan(src.serial, spare, tuple(moves))
            verify(inventory, plan)
            if groups is not None:
                try:
                    admit(inventory, plan, groups)
                except Ineligible:
                    continue
            return plan
    return None


def verify(inventory, plan):
    """Second proof by sorted spans and gaps. Do not use selection bitmaps."""
    inventory.validate()
    pages = {p.serial: p for p in inventory.pages}
    source = pages.get(plan.source)
    require(plan.spare in pages and not pages[plan.spare].spans, "missing spare")
    require(source is not None and 0 < source.used <= MAX_MOVE and source.used*2 <= source.units
            and len(source.spans) <= MAX_PIECES, "bad source")
    require(tuple(m.original for m in plan.moves) ==
            tuple(sorted(source.spans, key=lambda s: (-s.width, s.key))), "missing or reordered piece")
    # Reconstruct the earliest full contiguous hole using half-open ranges.
    gaps = {}
    for p in inventory.pages:
        if p.used*2 <= p.units or p.used <= source.used or p.used*source.units <= source.used*p.units:
            continue
        end = 0
        gaps[p.serial] = []
        for s in p.spans:
            if end < s.start:
                gaps[p.serial].append((end, s.start))
            end = s.start+s.width
        if end < p.units:
            gaps[p.serial].append((end, p.units))
    for m in plan.moves:
        width = m.original.width
        match = next(((p, i, a, b) for p, runs in gaps.items()
                      for i, (a, b) in enumerate(runs) if b-a >= width), None)
        require(match is not None, "insufficient contiguous space")
        page, i, lo, hi = match
        require((page, lo) == (m.receiver, m.start), "invalid placement or overlap")
        gaps[page][i] = lo+width, hi
    return source.units*UNIT, source.used*UNIT


# Runtime contract model. An owner proof needs all the original users of
# each resource, not just sampled descriptors. Deliberately exclude loaded,
# idle, unnamed and non-2D textures from this first activation surface.
class Ineligible(ValueError):
    pass


def guard(check, message):
    if not check:
        raise Ineligible(message)


@dataclass(frozen=True)
class Texture:
    width: int
    height: int
    mips: int
    format: int
    units: int
    # Layout is the ordinary shader-read resting state. Include the
    # complete physical description, cast list and identity in this token.
    descriptor: int
    single_plane_2d: bool
    shader_read_only: bool


@dataclass(frozen=True)
class Alias:
    handle: int                 # Includes generation.
    next_change: int
    shown: int                  # Exact Hosted generation.
    displayed_whole: bool
    open_changes: int


@dataclass(frozen=True)
class Owner:
    page: int
    span: Span
    hosted: int
    store_owner: int
    store_users: int
    name: int                   # Exact (file, texinfo, first, key) identity.
    texture: Texture
    aliases: tuple[Alias, ...]
    ordinary_mip: bool
    settled: bool
    external_objects: int
    pending_writes: int


def admit(inventory, plan, groups):
    verify(inventory, plan)
    guard(groups is not None, "no authoritative runtime owner census")
    admitted = []
    hosts, handles, names = set(), set(), set()
    for m in plan.moves:
        g = groups.get(m.original.key)
        guard(g is not None and (g.page, g.span) == (plan.source, m.original),
              "mismatched Piece or incomplete source coverage")
        guard(0 < g.hosted < LOST and g.hosted == g.store_owner and g.hosted not in hosts
              and 0 < g.name < LOST and g.name not in names and g.ordinary_mip
              and g.settled and g.external_objects == g.pending_writes == 0, "unsafe source")
        hosts.add(g.hosted)
        names.add(g.name)
        t = g.texture
        guard(t.single_plane_2d and t.shader_read_only and t.units == m.original.width
              and 0 < t.width <= 16384 and 0 < t.height <= 16384 and t.format > 0
              and 0 < t.mips <= max(t.width, t.height).bit_length() and 0 < t.descriptor < LOST,
              "unsupported resource")
        guard(0 < len(g.aliases) == g.store_users, "idle or partially visible source")
        for alias in g.aliases:
            guard(0 < alias.handle < LOST and alias.handle not in handles and alias.shown == g.hosted
                  and 0 <= alias.next_change < LOST and alias.displayed_whole
                  and alias.open_changes == 0, "changed or ambiguous alias")
            handles.add(alias.handle)
        admitted.append(g)
    return tuple(admitted)


@dataclass(frozen=True)
class Destination:
    old_key: int
    new_key: int
    hosted: int
    texture: Texture
    subresources: tuple[tuple[int, int], ...]


def prepared(original, plan, admitted, current, groups, destinations, quarantine):
    """Recheck before enqueuing one atomic exchange for every alias.

    The hypothetical allocator increments revision per exact reservation
    with no intervening reuse. Quarantine must remain held until actual
    source retirement. No in-place copy or early release is allowed.
    """
    guard(quarantine == (original.revision, plan.source, plan.spare), "quarantine lost")
    guard(admit(original, plan, groups) == admitted, "source changed during placement")
    current.validate()
    guard(current.revision == original.revision+len(plan.moves)
          and len(destinations) == len(plan.moves), "partial or raced batch")
    added = defaultdict(list)
    hosts = {g.hosted for g in admitted}
    for d, g, m in zip(destinations, admitted, plan.moves, strict=True):
        guard(d.old_key == g.span.key and d.texture == g.texture and 0 < d.hosted < LOST
              and d.hosted not in hosts, "wrong destination or duplicate identity")
        guard(d.subresources == tuple((i, i) for i in range(g.texture.mips)),
              "partial or reordered subresources")
        hosts.add(d.hosted)
        added[m.receiver].append(Span(m.start, m.original.width, d.new_key))
    expected = tuple(Page(p.serial, p.units, tuple(sorted((*p.spans, *added[p.serial]))))
                     for p in original.pages)
    guard(expected == current.pages, "source lost, partial reserve, extra growth or changed ownership")


def credit(original, plan, admitted, current, groups, destinations, quarantine, submission, completed,
           exchanges, final_releases, disposed, retired):
    """Retrospective synthetic receipt. Never used to predict release."""
    prepared(original, plan, admitted, current, groups, destinations, quarantine)
    guard(0 < submission <= completed < LOST, "unretired or lost fence")
    expected = tuple((a.handle, g.hosted, d.hosted) for g, d in zip(admitted, destinations, strict=True)
                     for a in g.aliases)
    guard(exchanges == expected, "missing or changed exchange")
    guard(tuple(sorted(final_releases)) == tuple(sorted(g.span.key for g in admitted))
          and disposed == (plan.source,), "old leases not retired or page not disposed")
    retired.validate()
    guard(retired.revision == current.revision+len(final_releases)
          and retired.pages == tuple(p for p in current.pages if p.serial != plan.source),
          "spare lost, new allocation or unverified disposal")
    return verify(original, plan)[0]


def snapshot(control, revision):
    spans = defaultdict(list)
    for key, (page, start, units, _) in control.owners.items():
        spans[page].append(Span(start, units, key))
    pages = []
    for serial, p in control.pages.items():
        allocated = tuple(sorted(spans.pop(serial, ())))
        bits = (1 << p.units)-1
        for span in allocated:
            bits ^= ((1 << span.width)-1) << span.start
        require(len(allocated) == p.count and bits == p.free, "lost control allocation")
        pages.append(Page(serial, p.units, allocated))
    require(not spans and sum(p.units for p in pages)*UNIT == control.capacity, "missing control page")
    return Inventory(revision, tuple(pages))


def analyze(capture, workload):
    samples = capture.samples
    require(capture.block == 128*MIB and capture.rows == capture.last_check
            and not samples[-1][7][4] and not samples[-1][7][7] and not samples[-1][8],
            "require complete unmodified lifetimes")
    control = rb.cohorts.Cohorts(rb.CONTROL)
    live, held, stats, fixed, observations = [0]*6, {}, [], [], []
    revision = 1
    for op, key, size, align in rb.placement.ROW.iter_unpack(memoryview(workload)[rb.placement.ROW.size:]):
        if op == 8:
            s = samples[len(stats)]
            require((key, size, align, len(held)) == (len(stats)+1, s[0], s[2], s[9])
                    and sum(live) == s[2] and live[1] == s[6][1][1] and live[2] == s[6][2][1]
                    and sum(live[p] for p in rb.CLASSES) == control.live, "census mismatch")
            other = s[6][1][0]+s[6][2][0]+live[5]
            require(other+sum(s[6][p][0] for p in rb.CLASSES) == s[1], "fixed classes diverged")
            fixed.append((other, s[6][1][0]//(128*MIB)+s[6][2][0]//(32*MIB)))
            stats.append(control.census())
            now = snapshot(control, revision)
            plan = select(now)
            if plan is not None:
                capacity, cost = verify(now, plan)
                try:
                    admit(now, plan, None)
                except Ineligible:
                    pass
                else:
                    raise ValueError("missing authority accepted")
            else:
                capacity = cost = 0
            observations.append((capacity, cost, len(plan.moves) if plan else 0,
                                 control.capacity+other-s[2], revision))
        elif op == 7:
            require(key in held, "unknown final release")
            pool, n = held.pop(key)
            live[pool] -= n
            if pool in rb.CLASSES:
                control.release(key)
                revision += 1
        else:
            pool = op-1
            require(key not in held and (pool in rb.CLASSES or (pool == 1 and align == UNIT
                    and size % UNIT == 0) or (pool == 2 and align == 4096) or pool == 5),
                    "invalid request")
            if pool in rb.CLASSES:
                control.allocate(key, pool, size, align)
                revision += 1
            live[pool] += size
            held[key] = pool, size
    require(len(stats) == len(samples), "partial checkpoint coverage")
    control_report = rb.cohorts.summary(samples, {rb.CONTROL: stats}, fixed, {})["arms"][rb.CONTROL]
    charges = [row[0] for row in observations]
    slack = [row[3] for row in observations]
    counts = Counter((capacity, cost, n) for capacity, cost, n, _, _ in observations)
    return dict(high_water=control_report, checkpoints=len(samples),
                threshold_bytes=3*128*MIB, threshold_met=sum(x >= 3*128*MIB for x in slack),
                free_bytes=describe(samples, slack), geometry_cuts=sum(bool(x) for x in charges),
                full_page_cuts=charges.count(64*MIB),
                distinct_eligible_revisions=len({r[4] for r in observations}),
                denied_missing_ownership=sum(bool(x) for x in charges),
                admitted=0, credited_bytes=0,
                final=dict(capacity=charges[-1], temporary_bytes=observations[-1][1],
                           pieces=observations[-1][2]),
                independent_cuts=[dict(capacity=cap, temporary_bytes=n, pieces=k, count=count)
                                  for (cap, n, k), count in sorted(counts.items())])


def run(path, digest, control_path, control_digest):
    capture, observed, workload = rb.placement.workload(path)
    require(observed == digest, "wrong source digest")
    raw = Path(control_path).read_bytes()
    require(sha256(raw).hexdigest() == control_digest, "wrong control digest")
    result = analyze(capture, workload)
    rb.verify(result["high_water"], json.loads(raw), digest, workload, len(capture.samples))
    return dict(scope="Independent single-census geometry only. Runtime ownership absent. No performance claims.",
                policy="whole_evacuation_v1", sha256=digest, control_sha256=control_digest,
                input_sha256=sha256(workload).hexdigest(), **result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    parser.add_argument("--sha256", required=True)
    parser.add_argument("--control", type=Path, required=True)
    parser.add_argument("--control-sha256", required=True)
    args = parser.parse_args()
    try:
        print(json.dumps(run(args.trace, args.sha256, args.control, args.control_sha256),
                         allow_nan=False, indent=2))
    except (OSError, ValueError, KeyError, TypeError) as exc:
        parser.error(str(exc))
