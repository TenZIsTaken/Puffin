"""Whole-heap evacuation certificates for validated physical stream snapshots.

An allocation's final release is the earliest observed end of its ownership.
It says nothing about earlier descriptor leases or whether that resource may
move. This tool authorizes zero moves. A certificate checks a more limited
question. Can every live piece on a donor be duplicated into disjoint aligned
holes without touching its original bytes, another donor or a new heap?

The suffix model also reserves every later recorded claim through the last
census, excludes donors with any churn, and requires each sink to retain a
strictly denser set of incumbents throughout. This uses hindsight, including
right-censored lifetimes. No inference of future stability from age is made.

A native prototype would need exact placement at the planned offsets,
revalidation of the pool revision, and all mips.rs checks on ownership,
pending changes, resource objects, uploads, planes and settlement. Reserve
every destination before copying. Keep the old backing until both the copy
fence and every pre-exchange descriptor use retire. Empty block retention is
allocator policy. A free span alone cannot return a physical heap.
"""

import argparse
from collections import defaultdict
from dataclasses import dataclass
from hashlib import sha256
from itertools import combinations
import json
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_stream_replay as stream
from translation_stream_replay import MIB, POOLS, require


CLASSES = (0, 2, 3, 4)
MAX_DONORS = 6
MAX_MOVES = 512
MAX_SPAN_TESTS = 2_000_000
SLICES = {"calm": (8*MIB, 12), "pressure": (32*MIB, 48)}


@dataclass(slots=True)
class Lease:
    key: int
    pool: int
    size: int
    align: int
    begin: int
    heap: int = 0
    at: int = 0
    end: int = stream.LIMIT + 1


def read(path):
    leases, marks = {}, []
    serial = 0

    def observe(us, opcode, key, a, b):
        nonlocal serial
        serial += 1
        flags, op = divmod(opcode, 256)
        if op == 1:
            leases[key] = Lease(key, flags & 7, a, b, serial)
        elif op == 2:
            leases[key].heap, leases[key].at = a, b
        elif op in (6, 7):
            leases[key].end = serial
        elif op == 8 and key == 5:
            marks.append(serial)

    capture, digest = stream.load(path, observe=observe, allow_high_water=False)
    final = capture.samples[-1]
    require(capture.samples[0][0] < final[0] and marks[-1] == capture.last_check, "bad interval")
    require(not final[8] and not final[7][4] and not final[7][7],
            "relocations, failures or cancellations lack an exact ownership model")
    # Ignore all open or completed work after the last confirmed census.
    kept = [p for p in leases.values() if p.begin <= marks[-1]]
    require(len(kept) == final[7][3], "unaccounted claim")
    for p in kept:
        if p.end > marks[-1]:
            p.end = stream.LIMIT + 1
        if p.pool in CLASSES:
            require(p.align == (4096 if p.pool == 2 else 65536) and p.size % p.align == 0,
                    "unsupported physical alignment")
    return capture, digest, marks, kept


def holes(block, occupied):
    """The union of current and future reservations may overlap in space."""
    end = 0
    result = []
    for p in sorted(occupied, key=lambda p: p.at):
        require(p.at + p.size <= block and p.at % p.align == 0, "source bounds")
        if p.at > end:
            result.append((end, p.at))
        end = max(end, p.at + p.size)
    if end < block:
        result.append((end, block))
    return result


class Pool:
    def __init__(self, pool, block, pieces, cut, last):
        self.pool, self.block = pool, block
        self.live, self.later = defaultdict(list), defaultdict(list)
        for p in pieces:
            if p.pool != pool or p.end <= cut:
                continue
            require(p.heap > 0, "pooled claim without an epoch")
            (self.live if p.begin <= cut else self.later)[p.heap].append(p)
        self.taken = {h: sum(p.size for p in rows) for h, rows in self.live.items()}
        self.stable = {h: sum(p.size for p in rows if p.end > last) for h, rows in self.live.items()}
        self.maximum = len(self.live) - (sum(self.taken.values()) + block - 1) // block

    def plan(self, strict, fill, dense_sinks=False):
        # Distinct targets, dedicated heaps and even compatible 64 KiB classes
        # stay separate. All choices use recorded physical pools.
        sparse = [h for h, used in self.taken.items() if 1000*used <= fill*self.block]
        fixed = [h for h in sparse if not strict or
                 (self.stable[h] == self.taken[h] and h not in self.later)]
        eligible = [h for h in fixed if len(self.live[h]) <= MAX_MOVES]
        choices = sorted(eligible, key=lambda h: (self.taken[h], len(self.live[h]), h))[:MAX_DONORS]
        stats = dict(sparse=len(sparse), stable_or_unconstrained=len(fixed),
                     over_piece_cap=len(fixed)-len(eligible), outside_search=len(eligible)-len(choices),
                     attempted=0, span_tests=0, limited=False)
        if not choices or self.maximum == 0:
            return [], stats
        density = self.stable if strict else self.taken
        # Counterfactual for shim.cpp's "elsewhere" hint. The actual shim's
        # relocation accepts a strictly denser sink even below that threshold.
        spans = [(h, a, b) for h, rows in self.live.items()
                 if not dense_sinks or density[h]*1000 > fill*self.block
                 for a, b in holes(self.block, rows + (self.later.get(h, []) if strict else []))]
        # Prefer complete donor sets, then lower duplication bytes and object count.
        for count in range(min(self.maximum, len(choices)), 0, -1):
            sets = sorted(combinations(choices, count), key=lambda group:
                          (sum(self.taken[h] for h in group), sum(len(self.live[h]) for h in group)))
            for group in sets:
                if sum(len(self.live[h]) for h in group) > MAX_MOVES:
                    continue
                stats["attempted"] += 1
                placements = self.pack(group, spans, density, stats)
                if stats["limited"]:
                    return [], stats
                if placements:
                    self.verify(placements, strict, fill, dense_sinks)
                    return placements, stats
        return [], stats

    def pack(self, group, spans, density, stats):
        free = [v for v in spans if v[0] not in group]
        pieces = [p for h in group for p in self.live[h]]
        if sum(b-a for _, a, b in free) < sum(p.size for p in pieces):
            return []
        moves = []
        for p in sorted(pieces, key=lambda x: (-x.size, -x.align, -self.taken[x.heap], x.key)):
            if stats["span_tests"] + len(free) > MAX_SPAN_TESTS:
                stats["limited"] = True
                return []
            stats["span_tests"] += len(free)
            best = None
            for i, (h, a, b) in enumerate(free):
                if density[h] <= self.taken[p.heap]:
                    continue
                at = (a + p.align - 1) & -p.align
                choice = b-a, -density[h], h, at, i
                if at+p.size <= b and (best is None or choice < best):
                    best = choice
            if best is None:
                return []  # never credit a partially emptied heap
            _, _, h, at, i = best
            _, a, b = free.pop(i)
            if at > a:
                free.append((h, a, at))
            if at+p.size < b:
                free.append((h, at+p.size, b))
            moves.append((p, h, at))
        return moves

    def verify(self, moves, strict, fill, dense_sinks=False):
        """Reconstruct both copies with a 4 KiB bitmap, independent of packing."""
        donors = {p.heap for p, _, _ in moves}
        require(donors <= self.live.keys() and self.pool in CLASSES, "foreign donor")
        pending = {p.key: p for h in donors for p in self.live[h]}
        occupied = {}
        for h, rows in self.live.items():
            bits = 0
            for p in rows:
                region = stream.mask(p.at, p.size)
                require(not bits & region, "live overlap")
                bits |= region
            require(bits.bit_count()*4096 == self.taken[h], "charge mismatch")
            if strict:
                for p in self.later.get(h, []):
                    bits |= stream.mask(p.at, p.size)
            occupied[h] = bits
        density = self.stable if strict else self.taken
        for p, target, at in moves:
            require(pending.pop(p.key, None) is p and p.pool == self.pool, "duplicate or foreign lease")
            require(self.taken[p.heap]*1000 <= fill*self.block, "not sparse")
            require(not strict or (self.stable[p.heap] == self.taken[p.heap] and p.heap not in self.later),
                    "donor churn")
            require(target not in donors and target in occupied and density[target] > self.taken[p.heap],
                    "invalid recipient")
            require(not dense_sinks or density[target]*1000 > fill*self.block, "sparse recipient")
            require(at >= 0 and at % p.align == 0 and at+p.size <= self.block, "destination bounds")
            region = stream.mask(at, p.size)
            require(not occupied[target] & region, "conflicting reservation")
            occupied[target] |= region
        require(not pending, "partial evacuation")


def batches(moves, budget, limit):
    """Construct next-fit slices without splitting a resource across looks."""
    count = used = objects = 0
    for p, _, _ in sorted(moves, key=lambda row: -row[0].size):
        if p.size > budget:
            return None
        if not objects or used+p.size > budget or objects == limit:
            count += 1
            used = objects = 0
        used += p.size
        objects += 1
    return count


def costs(moves):
    charge = sum(p.size for p, _, _ in moves)
    return dict(allocations=len(moves), duplicate_allocation_bytes=charge,
                constructive_slices={k: batches(moves, *limits) for k, limits in SLICES.items()})


def one_look(block, spare, moves, budget, limit):
    """Best complete subset of this certificate under one class's work cap.

    Score released capacity with a retained spare. A subset is independently
    valid because no destination can be a donor in the whole plan.
    """
    donors = sorted({p.heap for p, _, _ in moves})
    for count in range(len(donors), 0, -1):
        net = (count - int(not spare))*block
        if net == 0:
            break
        best = None
        for group in combinations(donors, count):
            charges = [p.size for p, _, _ in moves if p.heap in group]
            cost = sum(charges), len(charges)
            if cost[0] <= budget and cost[1] <= limit and (best is None or cost < best):
                best = cost
        if best is not None:
            return dict(after_one_spare_bytes=net, donors=count,
                        duplicate_allocation_bytes=best[0], allocations=best[1])
    return None


def summarize(pools, sample, strict, fill, dense_sinks):
    raw = less_spares = 0
    details, moves, productive = {}, [], []
    witness = sha256()
    for pool in pools:
        selected, search = pool.plan(strict, fill, dense_sinks)
        block = pool.block
        donors = {p.heap for p, _, _ in selected}
        spare = sample[6][pool.pool][0] > len(pool.live)*block
        gross = len(donors)*block
        net = max(0, gross - (0 if spare else block))
        raw += gross
        less_spares += net
        moves.extend(selected)
        if net:
            productive.extend(selected)
        for p, dest, at in selected:
            witness.update(struct.pack("<IIIIQQQ", p.pool, p.key, p.heap, dest, p.at, at, p.size))
        capped = {k: one_look(block, spare, selected, *limits) for k, limits in SLICES.items()}
        sparse_sinks = {h for _, h, _ in selected if pool.taken[h]*1000 <= fill*block}
        details[POOLS[pool.pool]] = dict(**search, donors=len(donors), one_look_in_pool=capped,
            sparse_recipients=len(sparse_sinks),
            bytes_into_sparse_recipients=sum(p.size for p, h, _ in selected if h in sparse_sinks),
            emptied_bytes=gross, after_one_spare_bytes=net, **costs(selected))
    return dict(emptied_bytes=raw, after_one_spare_bytes=less_spares, **costs(moves),
                only_pools_returning_capacity_with_a_spare=costs(productive),
                placement_sha256=witness.hexdigest(), pools=details)


def report(path, fill=500, dense_sinks=False):
    require(0 < fill <= 1000, "fill must be in 1..1000")
    capture, digest, marks, pieces = read(path)
    samples = capture.samples
    final = len(samples)-1
    cuts = {"first_peak": max(range(len(samples)), key=lambda i: samples[i][1]),
            "most_holes": max(range(len(samples)), key=lambda i: samples[i][4]),
            "last_minute": next(i for i, s in enumerate(samples) if s[0] >= samples[-1][0]-60_000_000),
            "final": final}
    results = {}
    for name, i in cuts.items():
        row = samples[i]
        pools = [Pool(p, capture.sizes[p], pieces, marks[i], marks[-1]) for p in CLASSES]
        for pool in pools:
            require(len(pool.live) == row[11][pool.pool]
                    and sum(pool.taken.values()) == row[6][pool.pool][1], "census mismatch")
        results[name] = dict(checkpoint=i+1, at_us=row[0], remaining_observation_us=samples[-1][0]-row[0],
            capacity_bytes=row[1], live_bytes=row[2], empty_bytes=row[3], holes_bytes=row[4],
            occupied_block_savings_ceiling_bytes=sum(p.maximum*p.block for p in pools),
            snapshot=summarize(pools, row, False, fill, dense_sinks),
            reserved_through_final=summarize(pools, row, True, fill, dense_sinks))
    return dict(sha256=digest, checkpoints=len(samples), excluded_tail_rows=capture.rows-capture.last_check,
        permission_proven_bytes=0, max_fill_per_thousand=fill, dense_sinks_only=dense_sinks,
        max_donors_per_pool=MAX_DONORS,
        max_moves_per_pool=MAX_MOVES, max_span_tests_per_pool=MAX_SPAN_TESTS,
        slice_limits_bytes_and_objects=SLICES,
        scope="Independent cuts on recorded heaps. No live move authorized. Hindsight suffix excludes later "
              "reservations. Duplicate charges are allocation sizes, not copy payloads. Emptying a block "
              "requires verified resource eligibility, an actual copy, publication and old descriptor retirement. "
              "Bounded greedy failures are inconclusive. Slices omit time budgets and command overhead.",
        cuts=results)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    parser.add_argument("--max-fill", type=int, default=500,
                        help="sensitivity only, per thousand. The runtime sparse threshold is 500")
    parser.add_argument("--dense-sinks", action="store_true",
                        help="also require sinks above the sparse threshold (through the end for the suffix)")
    args = parser.parse_args()
    try:
        print(json.dumps(report(args.trace, args.max_fill, args.dense_sinks), indent=2, allow_nan=False))
    except (ValueError, OSError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
