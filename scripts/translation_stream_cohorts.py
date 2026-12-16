"""Replay a complete authenticated PFSTRM allocation stream without moving textures.

Run python -IB scripts/translation_stream_cohorts.py TRACE --sha256 EXPECTED.
Optional --helper EXE uses the WARP helper from docs/windows-stream-replay.md
built with /DPUFFIN_STREAM_COHORTS=1. Use a trusted local binary only.
The helper first emits the original four D3D12MA controls. In four new arms
it acquires actual non-RT texture heaps and reserves 64 KiB slots. D3D12MA
still controls targets and 4 KiB textures. Dedicated charges remain fixed.

Only size, alignment, class, prior requests and completed final releases
influence the policy. Time in the policy means bytes of eligible requests.
The age arm remembers a retirement after at most 512 MiB of later traffic
for 512 MiB of further traffic, indexed by exact size. The pressure arm
checks whether 1 GiB is already live in this family before growing. The
primary arm combines either signal. On that signal buy up to 8 MiB of
whole copies of the triggering size, at least one copy. Otherwise buy
64 MiB. A global spare is the first empty heap until reused. All arms
use oldest-fit then lowest address, independent of heap size or signal.

The independent Python bitmaps and native interval maps must produce the
same placement history through every census. This is a serialized heap
capacity study only. It cannot measure residency, allocator latency, texture
creation, game frame time or translation overhead. A runtime design would
need exact allocation-info admission, heap ownership until final GPU and
descriptor release, synchronized growth and accounting, no-growth retry,
and explicit handling of constrained relocation. Never reuse a live slot.
"""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_stream_replay as stream
import translation_stream_placement as placement
from translation_stream_replay import MIB, require
from translation_stream_pairs import first_run


UNIT = 65536
TOP = 128*MIB
WINDOW = 512*MIB
HIGH = 1024*MIB
CLASSES = (0, 3, 4)
NAMES = ("oldest64", "recent_release", "high_water", "combined")
FIELDS = ("live", "capacity", "empty", "heaps", "singleton_free", "event_peak", "creations",
          "created_bytes", "probes", "traffic", "recent_growth", "pressure_growth", "fingerprint")


class Page:
    def __init__(self, units):
        self.units = units
        self.free = (1 << units)-1
        self.count = 0

    @property
    def free_bytes(self):
        return self.free.bit_count() * UNIT

    def reserve(self, width):
        if self.free.bit_count() < width:
            return None
        at = first_run(self.free, width)
        if at is not None:
            span = ((1 << width)-1) << at
            require(self.free & span == span and at + width <= self.units, "overlapping cohort placement")
            self.free ^= span
            self.count += 1
        return at

    def release(self, at, width):
        span = ((1 << width)-1) << at
        require(self.count > 0 and not self.free & span and at + width <= self.units,
                "stale cohort release")
        self.free |= span
        self.count -= 1


class Cohorts:
    def __init__(self, policy):
        require(policy in NAMES, "unknown policy")
        self.use_age = policy in ("recent_release", "combined")
        self.use_pressure = policy in ("high_water", "combined")
        self.pages = {}
        self.live = self.traffic = self.capacity = self.peak = 0
        self.serial = self.created = self.probes = 0
        self.recent_growth = self.pressure_growth = 0
        self.until = {}
        self.owners = {}
        self.spare = None
        self.fingerprint = 14695981039346656037

    def record(self, op, key, page, at, width):
        for word in (op, key, page, at, width):
            self.fingerprint = ((self.fingerprint ^ word) * 1099511628211) & ((1 << 64)-1)

    def grow(self, width):
        recent = self.use_age and self.traffic <= self.until.get(width, -1)
        pressure = self.use_pressure and self.live >= HIGH
        self.recent_growth += int(recent)
        self.pressure_growth += int(pressure)
        if recent or pressure:
            units = max(1, (8*MIB//UNIT)//width) * width
        else:
            units = 64*MIB//UNIT
        require(width <= units <= 64*MIB//UNIT and self.capacity + units*UNIT <= 4096*MIB,
                "invalid growth")
        self.serial += 1
        self.capacity += units*UNIT
        self.created += units*UNIT
        self.peak = max(self.peak, self.capacity)
        self.pages[self.serial] = Page(units)
        return self.serial

    def allocate(self, key, pool, size, align):
        require(key > 0 and key not in self.owners and pool in CLASSES and align == UNIT
                and 0 < size <= 16*MIB and size % UNIT == 0
                and stream.request_pool(pool, size, align) == pool, "ineligible or duplicate placement")
        width = size // UNIT
        for serial, page in self.pages.items():
            self.probes += 1
            at = page.reserve(width)
            if at is not None:
                break
        else:
            serial = self.grow(width)
            at = self.pages[serial].reserve(width)
            require(at == 0, "empty heap did not fit")
        if self.spare == serial:
            self.spare = None
        self.live += size
        self.traffic += size
        self.owners[key] = (serial, at, width, self.traffic)
        self.record(1, key, serial, at, width)

    def release(self, key):
        require(key in self.owners, "unknown cohort release")
        serial, at, width, birth = self.owners.pop(key)
        if self.traffic-birth <= WINDOW:
            self.until[width] = self.traffic + WINDOW
        self.live -= width*UNIT
        page = self.pages[serial]
        page.release(at, width)
        if page.count == 0:
            if self.spare is None:
                self.spare = serial
            else:
                self.capacity -= page.units*UNIT
                del self.pages[serial]
        self.record(7, key, serial, at, width)

    def census(self):
        capacity = free = empty = single = count = 0
        for serial, page in self.pages.items():
            capacity += page.units * UNIT
            count += page.count
            free += page.free_bytes
            require((page.count == 0) == (serial == self.spare), "spare ownership")
            if not page.count:
                require(page.free_bytes == page.units * UNIT, "incomplete empty page")
                empty += page.free_bytes
            if page.count == 1:
                single += page.free_bytes
        require(capacity == self.capacity and capacity-free == self.live and count == len(self.owners),
                "cohort census mismatch")
        return (self.live, capacity, empty, len(self.pages), single, self.peak, self.serial, self.created,
                self.probes, self.traffic, self.recent_growth, self.pressure_growth, self.fingerprint)


def model(capture, workload):
    require(capture.block == TOP, "requires 128 MiB top block")
    samples = capture.samples
    arms = {name: Cohorts(name) for name in NAMES}
    rows = {name: [] for name in arms}
    fixed = stream.Plan(stream.blocks(TOP))
    held = {}
    census = []
    for op, key, a, b in placement.ROW.iter_unpack(memoryview(workload)[placement.ROW.size:]):
        if op == 8:
            source = samples[len(census)]
            require((key, a, b, len(held)) == (len(census)+1, source[0], source[2], source[9]),
                    "input census changed")
            for name, policy in arms.items():
                require(policy.live + fixed.live == b and len(policy.owners)+len(fixed.active) == len(held),
                        "lost live requests")
                rows[name].append(policy.census())
            census.append((fixed.sample(fixed.live)[0], sum(page.count for page in fixed.arenas),
                           fixed.individual_creates, fixed.individual))
        elif op == 7:
            require(key in held, "unknown release")
            pool, size = held.pop(key)
            if pool in CLASSES:
                for policy in arms.values():
                    policy.release(key)
            else:
                fixed.release(key, size)
        else:
            pool = op-1
            require(0 <= pool <= 5 and key not in held and 0 < a <= 4096*MIB, "invalid request")
            held[key] = pool, a
            if pool in CLASSES:
                for policy in arms.values():
                    policy.allocate(key, pool, a, b)
            else:
                require((pool == 1 and b == UNIT and a <= TOP and a % UNIT == 0)
                        or (pool == 2 and b == 4096 and a <= TOP//4) or pool == 5,
                        "invalid fixed class")
                fixed.allocate(key, pool, a, b)
    require(len(census) == len(samples), "missing final checkpoint")
    # Ownership after the final census remains charged in all statistics.
    return rows, census


def validate_fixed(source, fixed, count, dedicated):
    # The remainder after dedicated allocations consists of 128 MiB RT/DS
    # and 32 MiB 4K-aligned blocks only. Recover both counts independently.
    rt, residual = divmod(fixed - dedicated - count*(TOP//4), TOP - TOP//4)
    require(residual == 0 and 0 <= rt <= count and rt*TOP >= source[6][1][1]
            and (count-rt)*(TOP//4) >= source[6][2][1], "invalid fixed class census")


def validate_native(capture, output, rows, fixed_model):
    samples = capture.samples
    n = len(samples)
    lines = output.splitlines(keepends=True)
    require(len(lines) == n*8 and all(line.endswith(b"\n") and len(line) <= 512 for line in lines),
            "partial or extra receipt")
    control = b"".join(lines[:4*n])
    previous = placement.summarize(capture, control.decode("ascii"))
    refs = {"matching_classes": [], "shared_standard": []}
    for i, name in enumerate(refs):
        refs[name] = [int(line.split()[4]) for line in lines[i*n:(i+1)*n]]
    fixed = []
    for arm, name in enumerate(NAMES, 4):
        for i, sample in enumerate(samples):
            words = lines[arm*n+i].split()
            require(len(words) == len(FIELDS)+8 and all(w.isdigit() and len(w) <= 20 for w in words),
                    "malformed cohort receipt")
            tag, seq, us, live, cap, blocks, dedicated, held, *custom = map(int, words)
            require((tag, seq, us, live, dedicated, held) ==
                    (arm, i+1, sample[0], sample[2], fixed_model[i][2], sample[9]),
                    "native request census differs")
            require(tuple(custom) == rows[name][i] and live <= cap + custom[1] <= 4096*MIB,
                    f"{name} checkpoint {i+1} differs from bitmap model")
            validate_fixed(sample, cap, blocks, fixed_model[i][3])
            if arm == 4:
                fixed.append((cap, blocks))
            require(fixed[i] == (cap, blocks), "fixed classes changed between native arms")
    return fixed, refs, dict(controls=previous, controls_stdout_sha256=sha256(control).hexdigest(),
                             stdout_sha256=sha256(output).hexdigest())


def compare(samples, candidate, reference):
    delta = [c - r for c, r in zip(candidate, reference, strict=True)]
    return dict(candidate_minus_reference_bytes=stream.describe(samples, delta) | {"minimum": min(delta)},
                lower=sum(x < 0 for x in delta), equal=delta.count(0), higher=sum(x > 0 for x in delta))


def summary(samples, rows, fixed, refs):
    fixed_caps, blocks = zip(*fixed, strict=True)
    growth = blocks[0] + sum(max(0, y-x) for x, y in zip(blocks, blocks[1:]))
    result = {}
    for name, records in rows.items():
        fields = dict(zip(FIELDS, zip(*records, strict=True), strict=True))
        caps = [f + c for f, c in zip(fixed_caps, fields["capacity"], strict=True)]
        holes = [c - l - e for c, l, e in zip(fields["capacity"], fields["live"], fields["empty"], strict=True)]
        require(all(s[2] <= cap <= 4096*MIB for s, cap in zip(samples, caps, strict=True))
                and min(holes) >= 0, "invalid modeled totals")
        result[name] = dict(capacity_bytes=stream.describe(samples, caps),
                            eligible_holes_bytes=stream.describe(samples, holes),
                            eligible_empty_bytes=stream.describe(samples, fields["empty"]),
                            eligible_single_survivor_free_bytes=stream.describe(samples, fields["singleton_free"]),
                            eligible_event_peak_bytes=fields["event_peak"][-1],
                            eligible_created_bytes=fields["created_bytes"][-1],
                            eligible_creations=fields["creations"][-1], eligible_final_heaps=fields["heaps"][-1],
                            eligible_heap_probes=fields["probes"][-1],
                            recent_growths=fields["recent_growth"][-1], pressure_growths=fields["pressure_growth"][-1],
                            placement_fingerprint=f"{fields['fingerprint'][-1]:016x}",
                            versus={k: compare(samples, caps, r) for k, r in refs.items()})
    return dict(fixed_growth_lower_bound=growth, fixed_capacity_bytes=stream.describe(samples, fixed_caps),
                arms=result)


def run(path, expected, helper=None):
    capture, digest, workload = placement.workload(path)
    require(digest == expected, "source digest differs from trusted receipt")
    samples = capture.samples
    require(not samples[-1][7][4], "failed creations are unsupported")
    rows, fixed = model(capture, workload)
    refs = {k: [s[5][k][0] for s in samples] for k in ("matching_classes", "shared_standard")}
    refs["recorded"] = [s[1] for s in samples]
    output = dict(scope="Full serialized allocation stream through final census. No route or timing claims.",
                  score=False, sha256=digest, input_sha256=sha256(workload).hexdigest(),
                  checkpoints=len(samples), first_us=samples[0][0], last_us=samples[-1][0],
                  excluded_tail_rows=capture.rows-capture.last_check, attempts=samples[-1][7][1],
                  released=samples[-1][7][6], held=samples[-1][9],
                  simultaneous_bytes=stream.describe(samples, [s[2] for s in samples]),
                  policy="eligible_64k_v1", primary="combined", traffic_window_bytes=WINDOW,
                  high_water_bytes=HIGH, model=summary(samples, rows, [f[:2] for f in fixed], refs))
    if helper is not None:
        exe = Path(helper).resolve(strict=True)
        identity = sha256(exe.read_bytes()).hexdigest()
        native = subprocess.run([str(exe)], input=workload, stdout=subprocess.PIPE, check=True, timeout=360)
        require(identity == sha256(exe.read_bytes()).hexdigest(), "helper changed")
        actual, controls, result = validate_native(capture, native.stdout, rows, fixed)
        controls["recorded"] = refs["recorded"]
        output["warp"] = dict(helper_sha256=identity, **result, **summary(samples, rows, actual, controls))
    return output


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=Path)
    parser.add_argument("--sha256", required=True, help="trusted SHA-256 of the entire source trace")
    parser.add_argument("--helper", type=Path, help="opt in to physical WARP heap replay")
    args = parser.parse_args()
    try:
        print(json.dumps(run(args.trace, args.sha256, args.helper), indent=2, allow_nan=False))
    except (ValueError, OSError, subprocess.SubprocessError) as exc:
        parser.error(str(exc))
