"""Validate streamed allocation ownership and replay non-moving heap layouts offline."""

import argparse
from bisect import bisect_left, insort
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
from struct import Struct
from zlib import crc32


MIB = 1 << 20
HEADER = Struct("<8sQQ")
PACKET = Struct("<III")
RECORD = Struct("<QIIQQ")
LIMIT = 1 << 22
POOLS = ("medium", "render_depth", "small4k", "large", "xlarge", "dedicated")


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def blocks(top):
    medium, tiny = (top // 2, top // 4) if top >= 16 * MIB else (top, top)
    return medium, top, tiny, medium, top


class Arena:
    """Online best fit. No future release, title address or driver offset is used."""

    def __init__(self, block, spare):
        self.block = block
        self.spare = spare
        self.holes = []
        self.starts = {}
        self.ends = {}
        self.created = self.empty = self.count = 0

    def insert(self, heap, start, size):
        if size:
            insort(self.holes, (size, heap, start))
            self.starts[heap, start] = size
            self.ends[heap, start + size] = size

    def remove(self, heap, start, size):
        item = size, heap, start
        require(self.holes.pop(bisect_left(self.holes, item)) == item, "missing free range")
        del self.starts[heap, start]
        del self.ends[heap, start + size]

    def allocate(self, size, align):
        require(size <= self.block, "request exceeds arena block")
        for i in range(bisect_left(self.holes, (size,)), len(self.holes)):
            span, heap, start = self.holes[i]
            at = (start + align - 1) & -align
            if at + size <= start + span:
                self.remove(heap, start, span)
                self.insert(heap, start, at - start)
                self.insert(heap, at + size, start + span - at - size)
                self.empty -= int(span == self.block)
                return heap, at
        self.created += 1
        self.count += 1
        self.insert(self.created, size, self.block - size)
        return self.created, 0

    def release(self, heap, at, size):
        if left := self.ends.get((heap, at)):
            self.remove(heap, at - left, left)
            at -= left
            size += left
        if right := self.starts.get((heap, at + size)):
            self.remove(heap, at + size, right)
            size += right
        if size == self.block:
            if self.empty >= self.spare:
                self.count -= 1
                return
            self.empty += 1
        self.insert(heap, at, size)


def mask(at, size):
    # At most 65,536 bits for a 256 MiB pooled block.
    return ((1 << (size // 4096)) - 1) << (at // 4096)


class Plan:
    """An independent byte occupancy map checks every simulated placement."""

    def __init__(self, sizes, spare=1, merge=False, unified=False, large_only=False):
        self.sizes, self.spare, self.merge = sizes, spare, merge
        self.unified = unified
        self.large_only = large_only
        self.arenas = [Arena(block, spare) for block in sizes]
        self.active = {}
        self.occupied = {}
        self.individual = 0
        self.individual_creates = 0
        self.live = 0

    def allocate(self, key, pool, size, align):
        self.live += size
        compatible = self.sizes[1] >= 64*MIB and align == 65536 and size <= 16*MIB
        merge = self.merge or (self.unified and compatible)
        index = 0 if merge and pool in (3, 4) else pool
        if self.large_only and compatible and pool == 4:
            index = 3
        if index == 5 or size > self.sizes[index]:
            self.individual += size
            self.individual_creates += 1
            self.active[key] = None
            return
        heap, at = self.arenas[index].allocate(size, align)
        span = mask(at, size)
        prior = self.occupied.get((index, heap), 0)
        require(not prior & span and at % align == 0 and at + size <= self.sizes[index],
                "invalid candidate placement")
        self.occupied[index, heap] = prior | span
        self.active[key] = index, heap, at

    def release(self, key, size):
        self.live -= size
        loc = self.active.pop(key)
        if loc is None:
            self.individual -= size
            return
        index, heap, at = loc
        self.arenas[index].release(heap, at, size)
        self.occupied[index, heap] ^= mask(at, size)
        if not self.occupied[index, heap]:
            del self.occupied[index, heap]

    def sample(self, live):
        require(live == self.live, "replay lost a live allocation")
        cap = self.individual + sum(a.count * a.block for a in self.arenas)
        require(cap >= live, "replay below simultaneous occupancy")
        return cap, sum(a.created for a in self.arenas), self.individual_creates


@dataclass(slots=True)
class Piece:
    pool: int
    size: int
    align: int
    start: int
    state: int = 1
    epoch: int = 0
    offset: int = 0


class Capture:
    def __init__(self, block, unix_us, custom=None, separate_xl=False):
        require(8 * MIB <= block <= 256 * MIB and block % MIB == 0, "invalid top block")
        self.block = block
        self.unix_us = unix_us
        normal = blocks(block)
        require(not separate_xl or block == 128*MIB, "invalid separate XL layout")
        reduced = normal[:4] + (64*MIB,) if block == 128*MIB else normal
        self.sizes = reduced if separate_xl else normal
        self.plans = {
            "matching_classes": Plan(normal),
            "shared_standard": Plan(normal, unified=True),
            "shared_large": Plan(normal, large_only=True),
            "separate64": Plan(reduced),
            "64MiB": Plan(blocks(64 * MIB)),
            "32MiB_no_spare": Plan(blocks(32 * MIB), spare=0),
            "64MiB_merged": Plan(tuple(n * MIB for n in (64, 64, 16, 64, 64)), merge=True),
        }
        if custom is not None:
            require(len(custom) == 5 and all(4 <= n <= 256 for n in custom), "need five block sizes in 4..256 MiB")
            self.plans["custom"] = Plan(tuple(n * MIB for n in custom))
        self.pieces = {}
        self.heaps = {}
        self.live = [0] * 6
        self.samples = []
        self.pairs = []
        self.ops = [0] * 8
        self.moves = self.us = self.pending = self.rows = self.last_check = 0

    def consume(self, us, op, key, a, b):
        self.rows += 1
        require(self.us <= us and self.rows <= LIMIT, "time reversed or event limit exceeded")
        self.us = us
        if op == 8:
            require(not self.pending and key == len(self.pairs), "torn checkpoint")
            if key == 0:
                self.check_us = us
            require(self.check_us == us and a >= b, "invalid checkpoint")
            self.pairs.append((a, b))
            if key == 5:
                self.checkpoint()
                self.last_check = self.rows
                self.pairs.clear()
            return
        require(not self.pairs, "incomplete checkpoint")
        flags, op = divmod(op, 256)
        require(1 <= op <= 7 and (op == 1 or (flags == 0 and a == b == 0) or (op == 2 and not flags)),
                "bad opcode or recorder overflow")
        self.ops[op] += 1
        if op == 1:
            pool = flags & 7
            require(len(self.pieces) < (1 << 17), "live allocation limit exceeded")
            require(key == self.ops[1] and flags < 16 and pool < 6, "invalid request ID or flags")
            require(0 < a <= (1 << 40) and a % 4096 == 0 and b in (4096, 65536, 4 * MIB),
                    "bad size or alignment")
            require(pool == 5 or a <= self.sizes[pool], "oversized source allocation")
            self.moves += bool(flags & 8)
            self.pending += 1
            self.pieces[key] = Piece(pool, a, b, us)
            # A shared run reports the physical pool for checking placement.
            # Restore nominal request classes only for policy comparisons.
            nominal = request_pool(pool, a, b)
            for plan in self.plans.values():
                plan.allocate(key, nominal, a, b)
            return
        p = self.pieces.get(key)
        require(p is not None, "unknown or retired allocation")
        if op == 2:
            require(p.state == 1 and b % p.align == 0, "invalid claim")
            if p.pool == 5:
                require(a == b == 0, "dedicated heap cannot be suballocated")
            else:
                require(0 < a <= self.ops[1] and b + p.size <= self.sizes[p.pool], "out of bounds")
                pool, bits = self.heaps.get(a, (p.pool, 0))
                span = mask(b, p.size)
                require(pool == p.pool and not bits & span, "overlap or mixed pool in recorded heap")
                self.heaps[a] = pool, bits | span
            p.epoch, p.offset = a, b
            self.live[p.pool] += p.size
        elif op in (3, 4):
            require(p.state == 2, "creation without claim")
            self.pending -= 1
        elif op == 5:
            require(p.state in (3, 4), "release without creation outcome")
            self.pending += 1
            if p.epoch:
                pool, bits = self.heaps[p.epoch]
                bits ^= mask(p.offset, p.size)
                if bits:
                    self.heaps[p.epoch] = pool, bits
                else:
                    del self.heaps[p.epoch]
            self.live[p.pool] -= p.size
        else:
            require((op, p.state) in ((6, 5), (7, 1)), "invalid release or cancellation")
            self.pending -= 1
            del self.pieces[key]
            for plan in self.plans.values():
                plan.release(key, p.size)
        p.state = op

    def checkpoint(self):
        require(len(self.samples) < 65536, "checkpoint limit exceeded")
        counts = [0] * 5
        for pool, _ in self.heaps.values():
            counts[pool] += 1
        empty = holes = 0
        for i, (cap, taken) in enumerate(self.pairs[:5]):
            size = self.sizes[i]
            require(taken == self.live[i] and cap % size == 0 and counts[i] * size <= cap,
                    "allocator pool disagrees with recorded ownership")
            empty += cap - counts[i] * size
            holes += counts[i] * size - taken
        capacity, live = self.pairs[-1]
        require(live == sum(self.live) and capacity == empty + holes + live, "allocator totals disagree")
        models = {name: plan.sample(live) for name, plan in self.plans.items()}
        ages = [0, 0, 0]
        for p in self.pieces.values():
            age = self.us - p.start
            ages[0 if age < 1_000_000 else 1 if age < 10_000_000 else 2] += p.size
        require(sum(ages) == live, "active bytes disagree with occupancy")
        self.samples.append((self.us, capacity, live, empty, holes, models, self.pairs.copy(),
                             self.ops.copy(), self.moves, len(self.pieces), ages, counts))


def request_pool(physical, size, align):
    if physical in (0, 3, 4) and align == 65536:
        return 0 if size <= MIB else 3 if size <= 4*MIB else 4
    return physical


def load(path, custom=None, observe=None):
    with Path(path).open("rb") as f:
        header = f.read(HEADER.size)
        require(len(header) == HEADER.size, "short header")
        magic, block, unix_us = HEADER.unpack(header)
        require(magic in (b"PFSTRM01", b"PFSTRM02"), "unknown stream trace")
        c = Capture(block, unix_us, custom, separate_xl=magic == b"PFSTRM02")
        digest = hashlib.sha256(header)
        check = crc32(header)
        seq = 0
        while head := f.read(PACKET.size):
            require(len(head) == PACKET.size, "truncated packet header")
            index, size, expected = PACKET.unpack(head)
            require(index == seq and 0 < size <= 65536 * RECORD.size and size % RECORD.size == 0,
                    "packet sequence or length invalid")
            payload = f.read(size)
            check = crc32(payload, crc32(head[:8], check))
            require(len(payload) == size and check == expected, "truncated or corrupt packet")
            digest.update(head)
            digest.update(payload)
            for row in RECORD.iter_unpack(payload):
                c.consume(*row)
                if observe is not None:
                    observe(*row)
            seq += 1
        require(not c.pairs and len(c.samples) >= 2, "missing complete checkpoints")
        return c, digest.hexdigest()


def describe(samples, values):
    duration = samples[-1][0] - samples[0][0]
    area = sum(values[i] * (samples[i + 1][0] - samples[i][0]) for i in range(len(values) - 1))
    return dict(peak=max(values), final=values[-1], time_mean=area / duration, byte_seconds=area / 1e6)


def report(c, digest, start_us=None, end_us=None):
    samples = [row for row in c.samples if (start_us is None or row[0] >= start_us)
               and (end_us is None or row[0] <= end_us)]
    require(len(samples) >= 2 and samples[-1][0] > samples[0][0], "insufficient comparison window")
    require((start_us is None or start_us >= 0) and (end_us is None or end_us <= c.samples[-1][0]),
            "requested interval outside capture")
    first, last = samples[0], samples[-1]
    ops = last[7]
    pools = {}
    for i, block in enumerate(c.sizes):
        cap, live = last[6][i]
        held = last[11][i] * block
        increases = sum(max(0, b[6][i][0] - a[6][i][0]) for a, b in zip(samples, samples[1:]))
        pools[POOLS[i]] = dict(block_bytes=block, final_capacity=cap, final_occupied=live,
                               final_empty_bytes=cap-held, final_hole_bytes=held-live,
                               minimum_new_blocks_in_window=increases//block,
                               sampled_peak_occupied=max(s[6][i][1] for s in samples))
    models = {}
    for name, plan in c.plans.items():
        models[name] = dict(block_bytes=plan.sizes, spares=plan.spare, merge_034=plan.merge,
                            shared_standard=plan.unified, shared_large=plan.large_only,
                            pooled_creations_to_end=last[5][name][1],
                            pooled_creations_in_window=last[5][name][1] - first[5][name][1],
                            dedicated_creations_in_window=last[5][name][2] - first[5][name][2],
                            bytes=describe(samples, [s[5][name][0] for s in samples]))
    return dict(sha256=digest, origin_utc_us=c.unix_us, top_block=c.block, checkpoints=len(samples),
                first_us=first[0], last_us=last[0], largest_gap_us=max(b[0] - a[0] for a, b in zip(samples, samples[1:])),
                uncheckpointed_tail_events=c.rows - c.last_check,
                totals_to_end=dict(attempts=ops[1], placement_failures=ops[4], cancelled=ops[7],
                                   created=ops[3], freed=ops[6], relocation_attempts=last[8], held=last[9]),
                measured_bytes={name: describe(samples, [s[i] for s in samples])
                                for i, name in enumerate(("capacity", "occupied", "empty_blocks", "holes"), 1)},
                final_held_bytes_by_age=dict(zip(("under_1s", "1_to_10s", "at_least_10s"), last[10])),
                pools=pools,
                modeled_layouts=models)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    parser.add_argument("--start-us", type=int)
    parser.add_argument("--end-us", type=int)
    parser.add_argument("--blocks-mib", type=int, nargs=5,
                        help="additional fixed plan in medium, RT/DS, 4K, large, XL order")
    args = parser.parse_args()
    try:
        result = report(*load(args.trace, args.blocks_mib), args.start_us, args.end_us)
    except (ValueError, OSError) as exc:
        parser.error(str(exc))
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
