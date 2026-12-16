"""Online, non-moving heap growth on recorded 128 MiB stream lifetimes.

Keep the nominal non-target 64 KiB classes apart. On a growth miss, buy
about 32 MiB in whole copies of the request. If that heap still exists at
the next miss, buy the remainder of one control block. Round the remainder
down to whole copies only if every request since the first miss was the
same size. Repeat. For a run of equal sizes s, a fresh pair fits exactly
floor(control / s) requests even if neither heap is a power of two.

No oracle for retirement times or the recorded placement is used. Mixed
sizes can strand a suffix on each side of a split and cost an extra heap.
Report the losses, exact creation counts and peaks between checkpoints.

A runtime prototype would need explicit heap sizes, one owner per heap,
per-class synchronization and retirement on the last allocation release.
The 64 KiB bitmaps can serve as the placement index. Preserve all existing
resource creation, pressure, no-growth retry and fence rules. Variable
block accounting and constrained relocation still need native support.
This is a serialized capacity model only. No device or title is used.
"""

import argparse
from bisect import bisect_left
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_stream_replay as stream
from translation_stream_placement import ROW, workload
from translation_stream_replay import MIB, require


UNIT = 65536
TOP = 128 * MIB
FIRST = 32 * MIB // UNIT
CLASSES = (0, 3, 4)
CONTROLS = ("matching_classes", "shared_standard", "shared_large", "separate64")


def first_run(free, width):
    """Least significant start of width consecutive one bits."""
    require(width > 0 and free >= 0, "invalid bitmap")
    n = 1
    while n < width and free:
        step = min(n, width - n)
        free &= free >> step
        n += step
    return (free & -free).bit_length() - 1 if free else None


class Heap:
    """Free bitmap for placement. Independent sorted intervals for validation."""

    def __init__(self, number, slots):
        self.number = number
        self.slots = slots
        self.free = (1 << slots) - 1
        self.spans = []

    def claim(self, key, at, width):
        end = at + width
        span = (at, end, key)
        i = bisect_left(self.spans, span)
        require(0 <= at < end <= self.slots and (not i or self.spans[i-1][1] <= at)
                and (i == len(self.spans) or end <= self.spans[i][0]), "overlap or bounds")
        self.spans.insert(i, span)
        self.free &= ~(((1 << width) - 1) << at)

    def release(self, key, at, width):
        span = (at, at + width, key)
        i = bisect_left(self.spans, span)
        require(i < len(self.spans) and self.spans[i] == span, "foreign or stale retirement")
        self.spans.pop(i)
        self.free |= ((1 << width) - 1) << at


class Pairs:
    def __init__(self, pool, round_mixed=False):
        require(pool in CLASSES, "unsupported pool")
        self.pool = pool
        self.budget = stream.blocks(TOP)[pool] // UNIT
        self.heaps = {}
        self.pending = self.spare = None
        self.repeat = None
        self.round_mixed = round_mixed
        self.created = self.capacity = self.created_bytes = 0

    def grow(self, width):
        if self.pending is None:
            self.repeat = width
            slots = FIRST // width * width
        else:
            slots = self.budget - self.pending.slots
            # Rounding for the new request can discard a suffix that fits a
            # different texture. Only specialize a run that has stayed uniform.
            if self.repeat == width or self.round_mixed:
                slots = slots // width * width
        require(width <= slots <= self.budget and self.spare is None, "invalid growth")
        self.created += 1
        heap = Heap(self.created, slots)
        self.heaps[heap.number] = heap
        self.pending = heap if self.pending is None else None
        self.capacity += slots * UNIT
        self.created_bytes += slots * UNIT
        return heap

    def allocate(self, key, size, align):
        require(align == UNIT and 0 < size <= 16*MIB and size % UNIT == 0
                and stream.request_pool(self.pool, size, align) == self.pool,
                "ineligible placement")
        width = size // UNIT
        if self.pending is not None and width != self.repeat:
            self.repeat = None
        # Occupied heaps before the spare, tightest total free capacity first.
        for heap in sorted(self.heaps.values(),
                           key=lambda h: (not h.spans, h.free.bit_count(), h.number)):
            at = first_run(heap.free, width)
            if at is not None:
                break
        else:
            heap, at = self.grow(width), 0
        heap.claim(key, at, width)
        if heap is self.spare:
            self.spare = None
        return heap, at

    def release(self, key, heap, at, size):
        require(self.heaps.get(heap.number) is heap and size % UNIT == 0, "wrong heap or size")
        heap.release(key, at, size // UNIT)
        if heap.spans:
            return
        # A single spare in the whole nominal class, never one per block size.
        if self.spare is None:
            self.spare = heap
            return
        if heap.slots < self.spare.slots:
            heap, self.spare = self.spare, heap
        del self.heaps[heap.number]
        self.capacity -= heap.slots * UNIT
        if heap is self.pending:
            self.pending = None

    def audit(self, owners):
        live = count = empty = total = 0
        for heap in self.heaps.values():
            free = (1 << heap.slots) - 1
            require((heap is self.spare) == (not heap.spans), "bad spare")
            total += heap.slots * UNIT
            if not heap.spans:
                empty += heap.slots * UNIT
            for at, end, key in heap.spans:
                size = (end - at) * UNIT
                require(owners.get(key) == (self.pool, size, heap, at), "ownership mismatch")
                count += 1
                live += size
                free -= (1 << end) - (1 << at)
            require(free == heap.free, "bitmap disagrees with intervals")
        require(total == self.capacity and empty + live <= total, "bad heap accounting")
        return live, count, empty


def comparison(samples, candidate, reference):
    delta = [a - b for a, b in zip(candidate, reference, strict=True)]
    return dict(reference_bytes=stream.describe(samples, reference),
                paired_minus_reference_bytes=stream.describe(samples, delta) | {"minimum": min(delta)},
                higher=sum(d > 0 for d in delta), equal=delta.count(0), lower=sum(d < 0 for d in delta))


def replay(path, round_mixed=False):
    capture, digest, binary = workload(path)
    require(capture.block == TOP, "requires 128 MiB top block")
    samples = capture.samples
    control = stream.Plan(stream.blocks(TOP))
    fixed = stream.Plan(stream.blocks(TOP))  # untouched RT/DS, small 4 KiB and dedicated
    pools = {p: Pairs(p, round_mixed) for p in CLASSES}
    owners = {}
    capacities, spare_bytes = [], []
    peaks = dict(paired=0, matching_classes=0, live=0)
    live = 0
    for op, key, a, b in ROW.iter_unpack(memoryview(binary)[ROW.size:]):
        if op == 8:
            sample = samples[len(capacities)]
            require((key, a, b, len(owners)) == (len(capacities)+1, sample[0], sample[2], sample[9])
                    and b == live and control.sample(live) == sample[5]["matching_classes"],
                    "source divergence")
            occupied, held, empty = map(sum, zip(*(p.audit(owners) for p in pools.values())))
            require(occupied + fixed.live == live and held + len(fixed.active) == len(owners)
                    and fixed.individual == control.individual, "lost placement")
            total = fixed.sample(live - occupied)[0] + sum(p.capacity for p in pools.values())
            require(total >= live + empty, "capacity below demand")
            capacities.append(total)
            spare_bytes.append(empty)
            continue
        if op == 7:
            pool, size, heap, at = owners.pop(key)
            if heap is None:
                fixed.release(key, size)
            else:
                pools[pool].release(key, heap, at, size)
            control.release(key, size)
            live -= size
            continue
        pool = op - 1
        require(0 <= pool <= 5 and key not in owners, "invalid request")
        if pool in pools:
            heap, at = pools[pool].allocate(key, a, b)
        else:
            fixed.allocate(key, pool, a, b)
            heap, at = None, 0
        owners[key] = (pool, a, heap, at)
        control.allocate(key, pool, a, b)
        live += a
        # Only reservations can increase a model's capacity. Include attempts
        # retired entirely between two samples, through the final census only.
        peaks["live"] = max(peaks["live"], live)
        peaks["matching_classes"] = max(peaks["matching_classes"], control.sample(live)[0])
        cap = fixed.sample(fixed.live)[0] + sum(p.capacity for p in pools.values())
        peaks["paired"] = max(peaks["paired"], cap)
    require(len(capacities) == len(samples), "missing census")
    comparisons = {name: comparison(samples, capacities, [s[5][name][0] for s in samples])
                   | dict(pooled_creations=samples[-1][5][name][1]) for name in CONTROLS}
    counts = samples[-1][7]
    return dict(scope="Serialized online model. Sampled capacity and separate event peaks. No device or timings.",
                sha256=digest, normalized_sha256=sha256(binary).hexdigest(),
                checkpoints=len(samples), first_us=samples[0][0], last_us=samples[-1][0],
                excluded_tail_rows=capture.rows-capture.last_check,
                attempts=counts[1], failed_placements=counts[4], held=len(owners),
                policy="request_pairs_v1" if round_mixed else "request_pairs_v2",
                first_target_bytes=FIRST*UNIT,
                event_peak_bytes=peaks, paired_capacity_bytes=stream.describe(samples, capacities),
                paired_class_empty_bytes=stream.describe(samples, spare_bytes),
                pooled_creations=fixed.sample(fixed.live)[1] + sum(p.created for p in pools.values()),
                dedicated_creations=fixed.individual_creates,
                paired_classes={stream.POOLS[k]: dict(creations=p.created, created_bytes=p.created_bytes,
                                final_heaps=len(p.heaps), final_capacity_bytes=p.capacity)
                                for k, p in pools.items()},
                versus_measured=comparison(samples, capacities, [s[1] for s in samples]),
                versus_models=comparisons)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    parser.add_argument("--round-mixed", action="store_true",
                        help="reproduce v1's unnecessary rounding on mixed-size growth")
    args = parser.parse_args()
    try:
        print(json.dumps(replay(args.trace, args.round_mixed), indent=2, allow_nan=False))
    except (ValueError, OSError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
