"""Offline byte model for versioned, bounded Object and Taken uploads.

This program uses synthetic inputs only. It simulates the two owned drains
individually. A reservation represents the existing full-size WC slice. The
additional RAM limit applies to pending, detached and accepted cached payloads
together. Python bookkeeping, execution history and simulated GPU bytes are
outside that limit. No timing is estimated.
"""

from collections import OrderedDict
from dataclasses import asdict, dataclass, field
import json


@dataclass(frozen=True)
class Policy:
    budget: int = 32 << 20
    entries: int = 256
    quantum: int = 4096
    max_copies: int = 8
    cost_per_copy: int = 4096

    def __post_init__(self):
        if (self.budget < 0 or self.entries < 0 or self.quantum <= 0
                or self.max_copies <= 0 or self.cost_per_copy < 0):
            raise ValueError("invalid limits")


def changed_runs(old, new, policy):
    """Return disjoint [begin, end) runs minimizing bytes plus a per-copy cost.

    Each clean interior gap can independently remove its length from one
    spanning copy by adding a command. Keep the best positive savings, subject
    to max_copies. Prefix and suffix always trim for free. The cost is in
    equivalent bytes and is a tunable hypothesis, never a timing result.
    """
    if len(new) == 0 or len(old) < len(new):
        raise ValueError("incompatible baseline")
    left = right = None
    gaps = []
    before, after = memoryview(old), memoryview(new)
    for start in range(0, len(new), policy.quantum):
        end = min(start + policy.quantum, len(new))
        if before[start:end] == after[start:end]:
            continue
        if left is None:
            left = start
        elif start - right > policy.cost_per_copy:
            gaps.append((right - start, right, start))
        right = end
    if left is None:
        return ()
    gaps.sort()
    runs = []
    for _, gap_at, next_at in sorted(gaps[:policy.max_copies - 1], key=lambda g: g[1]):
        runs.append((left, gap_at))
        left = next_at
    runs.append((left, right))
    return tuple(runs)


@dataclass(frozen=True, eq=False)
class Resource:
    """Identity is a fresh token per allocation, independent of slot recycling."""
    slot: int
    generation: int
    kind: str
    size: int
    clear_tail: int


@dataclass
class _Pending:
    data: bytearray
    cached: bool


@dataclass
class Counts:
    snapshots: int = 0
    snapshot_bytes: int = 0
    reservations: int = 0
    reserved_bytes: int = 0
    cached_capture_bytes: int = 0
    compared_bytes: int = 0
    staged_bytes: int = 0
    original_emitted_bytes: int = 0
    emitted_bytes: int = 0
    copies: int = 0


@dataclass
class _Batch:
    pending: dict = field(default_factory=dict)
    counts: Counts = field(default_factory=Counts)


@dataclass(frozen=True)
class Flight:
    number: int
    wait_for: int
    # Keep even fully elided destinations and reservations until retirement.
    holds: tuple
    # Immutable source slices stand in for writes to reserved WC memory.
    copies: tuple
    counts: Counts


class UploadModel:
    """Sequential model of producer critical sections and queue publication.

    Pass certified=True only with exclusive CPU ownership through publication,
    including aliases. Revoke before any writer or ownership change. A real
    implementation must serialize this check with writer submission.
    """

    def __init__(self, policy=Policy()):
        self.policy = policy
        self._active = {}
        self._certified = set()
        self._seen = set()
        self._generation = 0
        self._pending = _Batch()
        self._cut = None
        self._prior = OrderedDict()
        self._cache_entries = 0
        self.cache_bytes = self.high_water = 0
        self.published = self.copy_fence = self.finished = self.copy_completed = 0
        self.flights = OrderedDict()

    def allocate(self, slot, kind, size, *, clear_tail=0, certified=False):
        if slot in self._active or size <= 0 or clear_tail < 0:
            raise ValueError("invalid or occupied slot")
        if kind not in ("Object", "Taken") or (certified and kind != "Object"):
            raise ValueError("only read-only Objects can reuse a prior image")
        self._generation += 1
        resource = Resource(slot, self._generation, kind, size, clear_tail)
        self._active[slot] = resource
        if certified:
            self._certified.add(resource)
        return resource

    def _live(self, resource):
        if self._active.get(resource.slot) is not resource:
            raise ValueError("stale generation")

    def _forget(self, resource):
        if resource in self._prior:
            self.cache_bytes -= len(self._prior.pop(resource))
            self._cache_entries -= 1

    def revoke(self, resource):
        self._live(resource)
        self._certified.discard(resource)
        self._forget(resource)

    def release(self, resource):
        self.revoke(resource)
        del self._active[resource.slot]
        self._seen.discard(resource)

    def _admit(self, resource, size):
        # Evict accepted images only. A producer or a cut may still need its
        # entire pending image to stage a full fallback without a title read.
        if (size > self.policy.budget or self.policy.entries == 0
                or (resource.kind == "Object" and resource not in self._certified)):
            return False
        while (self.cache_bytes + size > self.policy.budget
               or self._cache_entries >= self.policy.entries):
            victim = next((k for k in self._prior if k is not resource), None)
            if victim is None:
                return False
            self._forget(victim)
        self.cache_bytes += size
        self._cache_entries += 1
        self.high_water = max(self.high_water, self.cache_bytes)
        return True

    def capture(self, resource, payload):
        """One existing first-use, close or open-lock upload event.

        None represents the complete zero fill on a failed title read. Every
        event still reads its own bytes, including uses under an open lock.
        """
        self._live(resource)
        if payload is None:
            payload = bytes(resource.size)
        if not isinstance(payload, (bytes, bytearray)) or len(payload) != resource.size:
            raise ValueError("expected a whole snapshot")
        first = resource not in self._seen
        count = resource.size + (resource.clear_tail if first else 0)
        self._seen.add(resource)
        batch = self._pending
        entry = batch.pending.get(resource)
        if entry is None:
            # Allocate the complete reservation before publication, even
            # if the object's contents might prove unchanged at the cut.
            entry = _Pending(bytearray(count), self._admit(resource, count))
            batch.pending[resource] = entry
            batch.counts.reservations += 1
            batch.counts.reserved_bytes += count
        # A recycled first upload initialized the longer suffix to zero.
        # Later writes replace only the payload and keep that suffix intact.
        entry.data[:resource.size] = payload
        batch.counts.snapshots += 1
        batch.counts.snapshot_bytes += count
        if entry.cached:
            batch.counts.cached_capture_bytes += count
        else:
            # Uncached lane represents producer writes directly to the
            # original WC reservation. No CPU comparison reads this memory.
            batch.counts.staged_bytes += count

    def cut(self):
        """Detach this drain. Producers may immediately start the next one."""
        if self._cut is not None:
            raise ValueError("a drain still awaits publication")
        self._cut, self._pending = self._pending, _Batch()

    def publish(self, *, accepted=True):
        """Plan under the ordered submission lock. Keep a rejected cut intact.

        A rejected attempt models pre-enqueue refusal only. Never retry work
        after an ambiguous queue or device failure.
        """
        if self._cut is None:
            raise ValueError("missing cut")
        batch = self._cut
        if not accepted:
            return None
        counts = batch.counts
        copies = []
        for key, entry in batch.pending.items():
            size = len(entry.data)
            counts.original_emitted_bytes += size
            safe = entry.cached and key in self._certified
            spans = ((0, size),)
            if safe and key in self._prior:
                counts.compared_bytes += size
                spans = changed_runs(self._prior[key], entry.data, self.policy)
            for start, end in spans:
                # This slice models the GPU-visible source, including the
                # eager lane. No mapped-memory read is required at runtime.
                copies.append((key, start, bytes(entry.data[start:end])))
                counts.emitted_bytes += end - start
                if entry.cached:
                    counts.staged_bytes += end - start
            self._forget(key)
            if safe:
                self._prior[key] = entry.data
            elif entry.cached:
                self.cache_bytes -= size
                self._cache_entries -= 1
        counts.copies = len(copies)
        self.published += 1
        # A logical fence for each nonempty batch is a conservative model
        # of the runtime's coalesced signals. Empty batches inherit debt.
        self.copy_fence += bool(copies)
        result = Flight(self.published, self.copy_fence, tuple(batch.pending), tuple(copies), counts)
        self.flights[self.published] = result
        self._cut = None
        return result

    def retire(self, finished, copy_completed):
        """Release a contiguous prefix after all participating queues finish."""
        if not self.finished <= finished <= self.published:
            raise ValueError("invalid finished prefix")
        if not self.copy_completed <= copy_completed <= self.copy_fence:
            raise ValueError("invalid completed copy prefix")
        if finished > self.finished and self.flights[finished].wait_for > copy_completed:
            raise ValueError("copy fence still outstanding")
        self.copy_completed = copy_completed
        while self.finished < finished:
            self.finished += 1
            del self.flights[self.finished]


def synthetic(policy=Policy()):
    """Compare behavior on deliberately different byte patterns."""
    for scenario in ("unchanged", "one_block", "alternating", "dense", "taken", "revoked"):
        model = UploadModel(policy)
        kind = "Taken" if scenario == "taken" else "Object"
        key = model.allocate(0, kind, 256 << 10, certified=kind == "Object")
        payload = bytearray(key.size)
        model.capture(key, payload)
        model.cut()
        first = model.publish()
        model.retire(first.number, first.wait_for)
        if scenario == "revoked":
            model.revoke(key)
        model.capture(key, payload)
        step = {"one_block": key.size, "alternating": 8192, "dense": 4096}.get(scenario)
        if step:
            for offset in range(0, key.size, step):
                payload[offset] = 1
        model.capture(key, payload)
        model.cut()
        result = model.publish()
        yield dict(pattern=scenario, **asdict(result.counts), cache_peak=model.high_water)


if __name__ == "__main__":
    print(json.dumps({"policy": asdict(Policy()), "synthetic": list(synthetic())}, indent=2))
