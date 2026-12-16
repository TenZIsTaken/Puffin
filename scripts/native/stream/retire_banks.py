"""Serialized allocation study on an authenticated stream and archived control.

Run python -IB scripts/native/stream/retire_banks.py TRACE --sha256 HASH
    --control COHORTS_JSON --control-sha256 HASH

Four fixed arms, one primary comparison. The pressure threshold is 1 GiB
before the incoming request. The control uses live eligible bytes alone.
Aggregate pressure also counts live fixed and dedicated allocations. The
isolation arm gives each occupied pressure bank one nominal size class.
An empty spare loses its class. The primary combines both changes. See
decision() for the predeclared criteria. No peeking at future retirements.

Only eligible 64 KiB textures change placement. Use the actual recorded
capacity of the other pools at each census. The helper used serialized
WARP pools, so its fixed component can differ. Require independent WARP
agreement on the eligible control history. Model first allocation at
request and end at final release, including across overlapping calls.
Changes to concurrency, creation costs, driver residency, pressure-driven
resource choices and frame costs are outside this counterfactual. No
live movement, image sharing, lifetime prediction or new alias barriers.
"""
import argparse
from bisect import bisect_left
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import translation_stream_cohorts as cohorts
import translation_stream_placement as placement
from translation_stream_replay import MIB, describe, request_pool, require


UNIT = 65536
HIGH = 1024 * MIB
CLASSES = (0, 3, 4)
CONTROL = "high_water"
PRIMARY = "retire_banks"
ARMS = {CONTROL: (False, False), "aggregate": (True, False),
        "isolate": (False, True), PRIMARY: (True, True)}


class Bank:
    """Interval allocator in whole 64 KiB units, lowest address first."""
    def __init__(self, width, isolate):
        self.width = width
        self.isolate = isolate
        self.pool = None
        self.free = [(0, width)]
        self.used = self.count = 0

    def take(self, pool, width):
        if self.pool is not None and self.pool != pool:
            return None
        for i, (lo, hi) in enumerate(self.free):
            if hi-lo >= width:
                if hi-lo == width:
                    del self.free[i]
                else:
                    self.free[i] = lo+width, hi
                self.used += width
                self.count += 1
                if self.isolate:
                    self.pool = pool
                return lo
        return None

    def put(self, lo, width):
        hi = lo + width
        i = bisect_left(self.free, (lo,))
        require(0 <= lo < hi <= self.width and width <= self.used and self.count > 0
                and (not i or self.free[i-1][1] <= lo)
                and (i == len(self.free) or hi <= self.free[i][0]), "invalid return")
        if i < len(self.free) and self.free[i][0] == hi:
            hi = self.free.pop(i)[1]
        if i and self.free[i-1][1] == lo:
            i -= 1
            lo = self.free.pop(i)[0]
        self.free.insert(i, (lo, hi))
        self.used -= width
        self.count -= 1
        if not self.count:
            require(not self.used and self.free == [(0, self.width)], "lost empty space")
            self.pool = None


class Policy:
    def __init__(self, name):
        self.aggregate, self.isolate = ARMS[name]
        self.banks = {}
        self.pieces = {}
        self.spare = None
        self.live = self.capacity = self.peak = self.max_banks = 0
        self.created = self.serial = self.probes = self.small = 0

    def allocate(self, key, pool, size, alignment, fixed_live):
        require(key > 0 and key not in self.pieces and 0 <= fixed_live
                and pool in CLASSES and alignment == UNIT and 0 < size <= 16*MIB
                and size % UNIT == 0 and request_pool(pool, size, alignment) == pool,
                "ineligible request or duplicate owner")
        width = size // UNIT
        for page, bank in self.banks.items():
            self.probes += 1
            at = bank.take(pool, width)
            if at is not None:
                break
        else:
            pressure = self.live + (fixed_live if self.aggregate else 0) >= HIGH
            units = max(1, (8*MIB)//size)*width if pressure else 64*MIB//UNIT
            require(len(self.banks) < 256 and self.capacity + units*UNIT <= 4096*MIB,
                    "policy needs fixed fallback")
            self.serial += 1
            page = self.serial
            bank = self.banks[page] = Bank(units, pressure and self.isolate)
            self.small += int(pressure)
            self.capacity += units*UNIT
            self.created += units*UNIT
            self.peak = max(self.peak, self.capacity)
            self.max_banks = max(self.max_banks, len(self.banks))
            at = bank.take(pool, width)
            require(at == 0, "empty bank cannot fit request")
        if self.spare == page:
            self.spare = None
        self.live += size
        self.pieces[key] = page, at, width
        return self.pieces[key]

    def release(self, key):
        require(key in self.pieces, "unknown final release")
        page, at, width = self.pieces.pop(key)
        bank = self.banks[page]
        bank.put(at, width)
        self.live -= width*UNIT
        if not bank.count:
            if self.spare is None:
                self.spare = page
            else:
                self.capacity -= bank.width*UNIT
                del self.banks[page]
        return page, at, width


class Oracle:
    """Independent bitmaps, keyed by original placements until final release."""
    def __init__(self):
        self.held = {}
        self.bits = {}

    def claim(self, key, pool, size, bank, piece):
        page, at, width = piece
        require(key not in self.held and width*UNIT == size and 0 <= at <= bank.width-width,
                "duplicate, resized or out-of-bounds placement")
        mask = ((1 << width)-1) << at
        require(not self.bits.get(page, 0) & mask and (not bank.isolate or bank.pool == pool),
                "alias or mixed bank")
        self.held[key] = piece
        self.bits[page] = self.bits.get(page, 0) | mask

    def free(self, key, piece):
        require(self.held.pop(key, None) == piece, "changed identity before retirement")
        page, at, width = piece
        mask = ((1 << width)-1) << at
        require(self.bits[page] & mask == mask, "retiring missing bytes")
        self.bits[page] ^= mask
        if not self.bits[page]:
            del self.bits[page]

    def check(self, policy, live):
        require(self.held == policy.pieces and policy.live == live
                and self.bits.keys() <= policy.banks.keys(), "moved or missing owner")
        capacity = empty = occupied = count = core_holes = singleton = 0
        for page, bank in policy.banks.items():
            bits = self.bits.get(page, 0)
            free = 0
            for start, stop in bank.free:
                require(0 <= start < stop <= bank.width, "bad free range")
                mask = ((1 << (stop-start))-1) << start
                require(not free & mask, "overlapping free ranges")
                free |= mask
            require(bits ^ free == (1 << bank.width)-1 and bank.used == bits.bit_count()
                    and (not bits) == (page == policy.spare) == (not bank.count),
                    "inconsistent occupancy")
            capacity += bank.width*UNIT
            occupied += bits.bit_count()*UNIT
            count += bank.count
            if not bits:
                empty += bank.width*UNIT
            elif bank.width == 64*MIB//UNIT:
                core_holes += free.bit_count()*UNIT
            if bank.count == 1:
                singleton += free.bit_count()*UNIT
        require(capacity == policy.capacity and occupied == live and count == len(self.held)
                and (not empty) == (policy.spare is None), "lost bytes or pieces")
        return capacity, capacity-live-empty, empty, core_holes, singleton


def analyze(capture, workload):
    samples = capture.samples
    require(capture.block == 128*MIB and capture.rows == capture.last_check
            and not samples[-1][7][4] and not samples[-1][7][7] and not samples[-1][8],
            "require full 128 MiB stream without tail, failed, canceled or moved requests")
    policies = {name: Policy(name) for name in ARMS}
    audits = {name: Oracle() for name in ARMS}
    reference = cohorts.Cohorts(CONTROL)
    owners = {}
    live = [0]*6
    rows = {name: [] for name in ARMS}
    fixed = []
    for op, key, size, align in placement.ROW.iter_unpack(memoryview(workload)[placement.ROW.size:]):
        if op == 8:
            source = samples[len(fixed)]
            require((key, size, align, len(owners)) == (len(fixed)+1, source[0], source[2], source[9])
                    and sum(live) == source[2] and live[1] == source[6][1][1] and live[2] == source[6][2][1],
                    "census diverged")
            other = source[6][1][0] + source[6][2][0] + live[5]
            require(other + sum(source[6][p][0] for p in CLASSES) == source[1], "fixed census mismatch")
            fixed.append(other)
            for name, policy in policies.items():
                rows[name].append(audits[name].check(policy, sum(live[p] for p in CLASSES)))
            require(rows[CONTROL][-1][:3] == (reference.capacity, reference.capacity-reference.live
                                            - reference.census()[2], reference.census()[2]),
                    "control capacity divergence")
        elif op == 7:
            require(key in owners, "unknown owner")
            pool, length = owners.pop(key)
            live[pool] -= length
            if pool in CLASSES:
                reference.release(key)
                for name, policy in policies.items():
                    audits[name].free(key, policy.release(key))
        else:
            pool = op-1
            require(key not in owners and (pool in CLASSES or (pool == 1 and align == UNIT
                    and size % UNIT == 0) or (pool == 2 and align == 4096) or pool == 5),
                    "invalid request")
            if pool in CLASSES:
                reference.allocate(key, pool, size, align)
                for name, policy in policies.items():
                    piece = policy.allocate(key, pool, size, align, live[1]+live[2]+live[5])
                    audits[name].claim(key, pool, size, policy.banks[piece[0]], piece)
                require(policies[CONTROL].pieces[key] == reference.owners[key][:3],
                        "control placement divergence")
            owners[key] = pool, size
            live[pool] += size
    require(len(fixed) == len(samples), "incomplete interval")
    control = policies[CONTROL]
    require((control.peak, control.created, control.serial, control.probes, control.small) ==
            (reference.peak, reference.created, reference.serial, reference.probes, reference.pressure_growth),
            "control accounting divergence")
    capacities = {name: [f + r[0] for f, r in zip(fixed, values, strict=True)]
                  for name, values in rows.items()}
    reports = {}
    fields = ("eligible_capacity", "eligible_holes", "eligible_empty", "core_holes", "singleton_holes")
    for name, policy in policies.items():
        report = {field+"_bytes": describe(samples, column)
                  for field, column in zip(fields, zip(*rows[name], strict=True), strict=True)}
        report.update(capacity_bytes=describe(samples, capacities[name]), eligible_creations=policy.serial,
                      eligible_created_bytes=policy.created, eligible_heap_probes=policy.probes,
                      eligible_event_peak_bytes=policy.peak, eligible_final_heaps=len(policy.banks),
                      eligible_max_heaps=policy.max_banks, pressure_growths=policy.small,
                      versus_high_water=cohorts.compare(samples, capacities[name], capacities[CONTROL]),
                      adverse_checkpoints=adverse(capacities[name], capacities[CONTROL]))
        reports[name] = report
    reports[CONTROL]["placement_fingerprint"] = f"{reference.fingerprint:016x}"
    return dict(arms=reports, decision=decision(samples, capacities, reports),
                fixed_capacity_bytes=describe(samples, fixed),
                simultaneous_bytes=describe(samples, [s[2] for s in samples]))


def adverse(candidate, control):
    """One-based inclusive checkpoint ranges and excess bytes."""
    out = []
    for i, (a, b) in enumerate(zip(candidate, control, strict=True), 1):
        if a > b:
            if out and out[-1][1:] == [i-1, a-b]:
                out[-1][1] = i
            else:
                out.append([i, i, a-b])
    return out


def decision(samples, capacities, reports):
    a, d = reports[CONTROL], reports[PRIMARY]
    control, candidate = capacities[CONTROL], capacities[PRIMARY]
    duration = samples[-1][0]-samples[0][0]
    saved = sum((control[i]-candidate[i])*(samples[i+1][0]-samples[i][0])
                for i in range(len(samples)-1))
    gates = dict(weighted_mean_saves_32_MiB=saved >= 32*MIB*duration,
                 final_no_higher=candidate[-1] <= control[-1],
                 sampled_peak_no_higher=max(candidate) <= max(control),
                 eligible_event_peak_no_higher=d["eligible_event_peak_bytes"] <= a["eligible_event_peak_bytes"],
                 creations_at_most_twice=d["eligible_creations"] <= 2*a["eligible_creations"],
                 probes_at_most_twice=d["eligible_heap_probes"] <= 2*a["eligible_heap_probes"])
    return dict(primary=PRIMARY, comparison=CONTROL, gates=gates, advance=all(gates.values()))


def verify(control, receipt, digest, workload, checkpoints):
    require(receipt["sha256"] == digest and receipt["input_sha256"] == sha256(workload).hexdigest()
            and receipt["checkpoints"] == checkpoints and receipt["excluded_tail_rows"] == 0
            and receipt["policy"] == "eligible_64k_v1" and receipt["high_water_bytes"] == HIGH,
            "archived control coverage mismatch")
    archived = receipt["warp"]["arms"][CONTROL]
    for field in ("eligible_creations", "eligible_created_bytes", "eligible_heap_probes",
                  "eligible_event_peak_bytes", "eligible_final_heaps", "pressure_growths",
                  "placement_fingerprint", "eligible_holes_bytes", "eligible_empty_bytes"):
        require(archived[field] == control[field], f"archived control differs at {field}")


def run(path, digest, control_path, control_digest):
    capture, observed, workload = placement.workload(path)
    require(observed == digest, "wrong source digest")
    raw = Path(control_path).read_bytes()
    require(sha256(raw).hexdigest() == control_digest, "wrong control digest")
    result = analyze(capture, workload)
    samples = capture.samples
    verify(result["arms"][CONTROL], json.loads(raw), digest, workload, len(samples))
    return dict(scope="Offline reservation model. Actual fixed censuses, no latency, residency or score.",
                sha256=digest, control_sha256=control_digest, input_sha256=sha256(workload).hexdigest(),
                policy="retire_banks_v1", checkpoints=len(samples), first_us=samples[0][0],
                last_us=samples[-1][0], attempts=samples[-1][7][1], released=samples[-1][7][6],
                held=samples[-1][9], **result)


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
