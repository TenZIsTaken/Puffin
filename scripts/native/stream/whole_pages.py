"""Compare high_water against exact-size physical pages for XL textures.

Run with the same TRACE, --sha256, --control and --control-sha256 arguments
as retire_banks.py. Requires the archived WARP control receipt. Reads no
image data. No device interaction.

XL is the existing >4 MiB nominal class of eligible, non-target, aligned
64 KiB requests up to 16 MiB. Create exactly one physical heap per XL owner
and destroy it on final release. No spare or mixed occupancy on that path.
Everything smaller keeps the high_water allocator, including its one spare.
The 1 GiB threshold counts all live eligible bytes including XL, never the
incoming request. Fixed and dedicated heaps use the original censuses.
Every XL creation counts against the creation limit and costs one probe
in the conservative work proxy even though no free range is searched.

Frozen decision against high_water requires >=32 MiB weighted mean savings,
no increase in sample peak, eligible event peak or final capacity, and at
most twice as many physical creations and probes. Reject unsupported work,
including hidden fallback, allocation failures, movement and uncovered
tails. Neither result authorizes changing actual ownership or lifetimes.
"""
import argparse
from collections import ChainMap
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import retire_banks as rb
from translation_stream_replay import MIB, describe, require


NAME = "whole_xl"
UNIT = rb.UNIT


class Whole:
    """Maintain strictly separated heap identifiers for the two allocators."""
    def __init__(self):
        # Aggregate counts live whole XL bytes here, not the fixed classes.
        self.slots = rb.Policy("aggregate")
        self.whole = {}
        self.banks = ChainMap(self.slots.banks, self.whole)
        self.pieces = {}
        self.xl_live = self.xl_peak = self.xl_count = self.xl_created = 0
        self.peak = self.max_banks = 0

    @property
    def capacity(self):
        return self.slots.capacity + self.xl_live

    @property
    def live(self):
        return self.slots.live + self.xl_live

    @property
    def spare(self):
        return self.slots.spare

    def allocate(self, key, pool, size, align):
        require(key > 0 and key not in self.pieces, "duplicate or invalid key")
        if pool == 4:
            require(4*MIB < size <= 16*MIB and align == UNIT and size % UNIT == 0,
                    "ineligible whole page")
            self.xl_count += 1
            # Negative IDs are model-local. Monotone and never recycled.
            page = -self.xl_count
            width = size//UNIT
            bank = self.whole[page] = rb.Bank(width, True)
            require(bank.take(pool, width) == 0 and not bank.free, "whole page placement")
            piece = page, 0, width
            self.xl_live += size
            self.xl_created += size
            self.xl_peak = max(self.xl_peak, self.xl_live)
        else:
            piece = self.slots.allocate(key, pool, size, align, self.xl_live)
        # Reject the entire scenario if any owner needs a different fallback.
        count = len(self.slots.banks) + len(self.whole)
        require(count <= 256 and self.capacity <= 4096*MIB, "bounded allocator requires fallback")
        self.peak = max(self.peak, self.capacity)
        self.max_banks = max(self.max_banks, count)
        self.pieces[key] = piece
        return piece

    def release(self, key):
        require(key in self.pieces, "unknown final release")
        page, at, width = piece = self.pieces.pop(key)
        if page < 0:
            bank = self.whole.pop(page)
            require(bank.count == 1 and width == bank.width and at == 0, "partial XL release")
            bank.put(at, width)
            self.xl_live -= width*UNIT
        else:
            require(self.slots.release(key) == piece, "changed suballocation")
        return piece


def receipt(allocator, live, other, empty, core_holes, singleton):
    capacity = allocator.capacity
    holes = capacity-live-empty
    require(holes >= core_holes >= 0, "reserve accounting")
    return dict(capacity_bytes=capacity+other, eligible_capacity_bytes=capacity, eligible_holes_bytes=holes,
                eligible_empty_bytes=empty, core_holes_bytes=core_holes,
                pressure_holes_bytes=holes-core_holes, singleton_holes_bytes=singleton)


def compare(samples, rows, control, whole):
    reports, capacities = {}, {}
    for i, name in enumerate((rb.CONTROL, NAME)):
        data = {field: [r[i][field] for r in rows] for field in rows[0][i]}
        capacities[name] = data["capacity_bytes"]
        reports[name] = {k: describe(samples, values) for k, values in data.items()}
    a, d = reports[rb.CONTROL], reports[NAME]
    a.update(placement_fingerprint=f"{control.fingerprint:016x}", eligible_creations=control.serial,
             eligible_created_bytes=control.created, eligible_heap_probes=control.probes,
             eligible_event_peak_bytes=control.peak, eligible_final_heaps=len(control.pages),
             pressure_growths=control.pressure_growth)
    d.update(eligible_creations=whole.slots.serial+whole.xl_count,
             eligible_created_bytes=whole.slots.created+whole.xl_created,
             eligible_heap_probes=whole.slots.probes+whole.xl_count,
             eligible_event_peak_bytes=whole.peak, eligible_final_heaps=len(whole.banks),
             eligible_max_heaps=whole.max_banks, pressure_growths=whole.slots.small,
             whole_creations=whole.xl_count, whole_created_bytes=whole.xl_created,
             whole_releases=whole.xl_count-len(whole.whole), whole_final_heaps=len(whole.whole),
             whole_final_bytes=whole.xl_live, whole_event_peak_bytes=whole.xl_peak)
    before, after = capacities[rb.CONTROL], capacities[NAME]
    d["versus_high_water"] = rb.cohorts.compare(samples, after, before)
    d["adverse_checkpoints"] = rb.adverse(after, before)
    # Reuse the original decision gates unchanged under their positional keys.
    decision = rb.decision(samples, {rb.CONTROL: before, rb.PRIMARY: after},
                           {rb.CONTROL: a, rb.PRIMARY: d}) | {"primary": NAME}
    loss = [b-a for a, b in zip(before, after, strict=True)]
    indexes = {"largest_increase": loss.index(max(loss)), "largest_saving": loss.index(min(loss)),
               "sample_peak": after.index(max(after)), "final": len(rows)-1}
    evidence = {k: dict(checkpoint=i+1, delta_bytes=loss[i], high_water=rows[i][0],
                        whole_xl=rows[i][1], live_xl_bytes=rows[i][2]) for k, i in indexes.items()}
    return dict(arms=reports, decision=decision, breakdown=evidence,
                simultaneous_bytes=describe(samples, [s[2] for s in samples]))


def analyze(capture, workload):
    samples = capture.samples
    require(capture.block == 128*MIB and capture.rows == capture.last_check
            and not samples[-1][7][4] and not samples[-1][7][7] and not samples[-1][8],
            "require full 128 MiB stream without tail, failed, canceled or moved requests")
    control, whole, oracle = rb.cohorts.Cohorts(rb.CONTROL), Whole(), rb.Oracle()
    held, rows = {}, []
    live = [0]*6
    for op, key, size, align in rb.placement.ROW.iter_unpack(memoryview(workload)[rb.placement.ROW.size:]):
        if op == 8:
            sample = samples[len(rows)]
            require((key, size, align, len(held)) == (len(rows)+1, sample[0], sample[2], sample[9])
                    and sum(live) == sample[2] and live[1] == sample[6][1][1] and live[2] == sample[6][2][1],
                    "census mismatch")
            other = sample[6][1][0] + sample[6][2][0] + live[5]
            require(other + sum(sample[6][p][0] for p in rb.CLASSES) == sample[1], "fixed mismatch")
            eligible = sum(live[p] for p in rb.CLASSES)
            require(eligible == control.live and live[4] == whole.xl_live
                    and whole.pieces.keys() == control.owners.keys(), "owner or class mismatch")
            _, _, empty, _, single, *_ = control.census()
            core = sum(p.free_bytes for p in control.pages.values() if p.count and p.units*UNIT == 64*MIB)
            a = receipt(control, eligible, other, empty, core, single)
            _, _, empty, core, single = oracle.check(whole, eligible)
            d = receipt(whole, eligible, other, empty, core, single)
            rows.append((a, d, whole.xl_live))
        elif op == 7:
            require(key in held, "unknown release")
            pool, length = held.pop(key)
            live[pool] -= length
            if pool in rb.CLASSES:
                control.release(key)
                oracle.free(key, whole.release(key))
        else:
            pool = op-1
            require(key not in held and (pool in rb.CLASSES or (pool == 1 and align == UNIT
                    and size % UNIT == 0) or (pool == 2 and align == 4096) or pool == 5),
                    "invalid request")
            if pool in rb.CLASSES:
                control.allocate(key, pool, size, align)
                piece = whole.allocate(key, pool, size, align)
                oracle.claim(key, pool, size, whole.banks[piece[0]], piece)
            live[pool] += size
            held[key] = pool, size
    require(len(samples) == len(rows), "missing census")
    return compare(samples, rows, control, whole)


def run(path, digest, control_path, control_digest):
    capture, observed, workload = rb.placement.workload(path)
    require(observed == digest, "wrong source digest")
    raw = Path(control_path).read_bytes()
    require(sha256(raw).hexdigest() == control_digest, "wrong control digest")
    result = analyze(capture, workload)
    samples = capture.samples
    rb.verify(result["arms"][rb.CONTROL], json.loads(raw), digest, workload, len(samples))
    return dict(scope="Offline reservation model. Actual fixed censuses, no latency, residency or score.",
                sha256=digest, control_sha256=control_digest, input_sha256=sha256(workload).hexdigest(),
                policy="whole_xl_v1", checkpoints=len(samples), first_us=samples[0][0],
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
