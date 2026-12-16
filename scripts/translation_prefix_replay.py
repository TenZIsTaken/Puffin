"""Audit LARP_PREFIX_TIMES=1 records from a private run directory.

Use only matched graphics splits and their already landed timestamp spans.
These are retrospective intersections of recorded intervals. There is no
proof of an earlier legal cut, GPU idleness, recovered time or native parity.
"""

import argparse
from collections import Counter
from dataclasses import dataclass
import json
from pathlib import Path
import re


CAP = 128
MAX_SLOT = 256
MAX_SPLITS = 10_000_000
MASK = (1 << 64) - 1
MICRO = 1_000_000
COUNTERS = ("live_splits", "sampled", "incomplete_input", "bad_attachment", "ring_contention",
            "ring_full", "duplicate_id", "expired", "matched", "unavailable_scan")
SOURCES = ("worker", "inline", "direct", "upper_bound")
MARK = "graphics split "
LABEL = "larp_gpu::host::sendprep::prefix: " + MARK
DETAIL = re.compile(r"readiness v1 head=(\[[0-9, ]+\]) groups=(\[[0-9, \[\]]+\])")
COVERAGE = re.compile(r"coverage v1 totals=(\[[0-9, ]+\]) pending=(0|[1-9][0-9]*)")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def sampled(i):
    # Wrapping 64-bit arithmetic, independent of interpolation or CPU time.
    x = ((i ^ (i >> 30)) * 0xbf58476d1ce4e5b9) & MASK
    x = ((x ^ (x >> 27)) * 0x94d049bb133111eb) & MASK
    return ((x ^ (x >> 31)) & 63) == 0


def words(row, size):
    require(isinstance(row, list) and len(row) == size
            and all(type(n) is int and 0 <= n <= MASK for n in row), f"expected {size} unsigned words")
    return row


@dataclass(frozen=True)
class Group:
    end: int
    ready: int
    worker: int
    inline: int
    direct: int
    upper_bound: int
    start: int
    send: int
    submitted: int
    submission: int
    fence: int
    clock: int
    waits: int
    blocked: int
    reach: int
    first: int
    last: int
    before: int

    @property
    def sources(self):
        return (self.worker, self.inline, self.direct, self.upper_bound)


@dataclass(frozen=True)
class Trial:
    sequence: int
    frame: int
    entered: int
    drained: int
    proof: int
    hz: int
    groups: tuple

    @classmethod
    def decode(cls, head, rows):
        require(isinstance(rows, list) and 2 <= len(rows) <= 3, "expected two or three groups")
        t = cls(*words(head, 6), tuple(Group(*words(row, 18)) for row in rows))
        require(t.sequence > 0 and sampled(t.sequence), "invalid deterministic split sample")
        require(t.entered <= t.drained <= t.proof and t.hz > 0, "invalid drain, proof or frequency")
        last, end = t.proof, 0
        for g in t.groups:
            require(end < g.end <= MAX_SLOT and sum(g.sources) == g.end-end, "invalid slot coverage")
            require(g.ready <= t.drained and (not (g.direct or g.upper_bound) or g.ready >= t.entered),
                    "slot readiness outside drain")
            require(last <= g.start <= g.before <= g.send <= g.submitted, "invalid group or calibration order")
            require(g.waits <= 7 and g.blocked in (0, 1), "unknown waits or blocked flag")
            require(g.clock and 0 < g.first <= g.last, "missing or reversed landed span")
            last, end = g.submitted, g.end
        return t


def parse(lines):
    """One coverage line closes each report. Trials can land out of sequence."""
    calls, reports = {}, []
    previous = [0] * len(COUNTERS)
    batch = expected = batch_max = 0
    for line_number, line in enumerate(lines, 1):
        if MARK not in line:
            continue
        require(line.count(LABEL) == 1 and len(line) <= 4096, f"unrecognized split line {line_number}")
        text = line.partition(LABEL)[2].strip()
        if m := DETAIL.fullmatch(text):
            t = Trial.decode(json.loads(m[1]), json.loads(m[2]))
            require(t.sequence not in calls, "duplicate split sequence")
            calls[t.sequence] = t
            batch += 1
            batch_max = max(batch_max, t.sequence)
            require(batch <= CAP, "too many matches in one ring drain")
            continue
        m = COVERAGE.fullmatch(text)
        require(m, f"unknown or truncated record on line {line_number}")
        totals = words(json.loads(m[1]), len(COUNTERS))
        pending = int(m[2])
        require(all(x >= y for x, y in zip(totals, previous)), "cumulative counter decreased")
        live, selected = totals[:2]
        require(live <= MAX_SPLITS and totals[8] == len(calls), "split limit or missing matched records")
        require(pending + batch + totals[7] - previous[7] <= CAP, "ring accounting exceeds capacity")
        require(batch_max <= live, "future split sequence")
        expected += sum(sampled(i) for i in range(previous[0]+1, live+1))
        # The graphics submit lock serializes split selection. One producer
        # may be between incrementing live and sampled. Other losses can
        # update while logging, after the pending snapshot under the lock.
        known = totals[7] + totals[8] + pending
        accounted = sum(totals[2:9]) + pending
        require(known <= min(expected, selected) and previous[1] <= expected
                and expected <= selected+1, "inconsistent sample coverage")
        if reports:
            require(reports[-1]["accounted"] <= selected, "outcomes exceed following sample count")
        reports.append(dict(totals=dict(zip(COUNTERS, totals)), pending=pending,
                            deterministic_samples=expected, accounted=accounted,
                            selected_minus_expected=selected-expected,
                            selected_minus_accounted=selected-accounted))
        batch = batch_max = 0
        previous = totals
    require(reports and not batch, "missing coverage report or incomplete final report")
    ordered = sorted(calls.values(), key=lambda t: t.sequence)
    prior = None
    for t in ordered:
        require(t.hz == ordered[0].hz, "graphics frequency changed")
        for g in t.groups:
            require(g.submission > 0 and g.fence > 0, "missing full ID or fence")
            if prior:
                require(g.submission > prior.submission and g.fence > prior.fence
                        and g.clock >= prior.clock and g.start >= prior.submitted,
                        "submission, fence or send order changed")
                require(g.first >= prior.last, "overlapping or reversed landed spans")
                require(not g.reach or g.reach >= prior.last, "previous reach misses a known prior span")
            prior = g
    return ordered, reports


def margin(hz, guard_us):
    return guard_us + 1 + (MICRO + hz-1)//hz


def calibrated(t, guard_us):
    # Compare successive brackets within this split only. The clock does
    # not need to stay perfectly synchronized over the entire session.
    slack = 2 * margin(t.hz, guard_us)
    for a, b in zip(t.groups, t.groups[1:]):
        delta = (b.clock-a.clock)*MICRO
        if not (b.before-a.send-slack)*t.hz <= delta <= (b.send-a.before+slack)*t.hz:
            return False
    return True


def gap(g, hz, guard_us):
    """Conservative CPU interval in whole us. No endpoint interpolation.

    The queue clock sample occurred somewhere in [before,send]. Move the
    previous reach as late and the pre-send cut as early as this permits.
    Shrink both ends for the two clock resolutions and a sensitivity margin.
    """
    if not g.reach:
        return None, "no_previous_mark"
    if g.first < g.clock:
        return None, "first_before_calibration"
    if g.reach >= g.clock:
        return (0, 0), "no_uncovered_presend"
    guard = margin(hz, guard_us)
    left = g.send - ((g.clock-g.reach)*MICRO // hz) + guard
    right = g.before - guard
    if left < 0:
        return None, "reach_before_host_epoch"
    if right <= left:
        return (0, 0), "consumed_by_clock_margin"
    return (left, right), "measured"


def overlap(interval, start, end):
    if interval is None:
        return None
    lo, hi = max(start, interval[0]), min(end, interval[1])
    return (lo, max(lo, hi))


def union_us(intervals):
    total = stop = 0
    for lo, hi in sorted(i for i in intervals if i is not None):
        total += max(0, hi-max(stop, lo))
        stop = max(stop, hi)
    return total


def prefixes(t, guard_us):
    ready = t.entered
    waits = 0
    blocked = upper = False
    full_flags = any(g.waits or g.blocked or g.upper_bound for g in t.groups)
    aligned = calibrated(t, guard_us)
    # Exclude the last group from prefix opportunities, but require its
    # entire row and ordering to validate the matched call.
    for i, g in enumerate(t.groups[:-1]):
        ready = max(ready, g.ready)
        waits |= g.waits
        blocked |= bool(g.blocked)
        upper |= bool(g.upper_bound)
        interval, reason = gap(g, t.hz, guard_us)
        minimal, _ = gap(g, t.hz, 0)
        if not aligned:
            interval = minimal = None
            reason = "inconsistent_clock_brackets"
        yield dict(sequence=t.sequence, frame=t.frame, group=i, end=g.end, submission=g.submission,
                   fence=g.fence, prefix_ready_us=ready, sources=dict(zip(SOURCES, g.sources)),
                   prior_or_current_wait_mask=waits, blocked=blocked, upper_bound=upper,
                   flags_anywhere_in_call=full_flags, coverage=reason,
                   preparation_to_calibration_us=g.before-g.start, calibration_bracket_us=g.send-g.before,
                   send_to_submitted_us=g.submitted-g.send, remaining_drain_us=t.drained-ready,
                   remaining_to_proof_us=t.proof-ready, pre_send=interval,
                   before_drain=overlap(interval, ready, t.drained),
                   before_proof=overlap(interval, ready, t.proof),
                   before_drain_no_extra_margin=overlap(minimal, ready, t.drained))


def summary(rows):
    measured = [r for r in rows if r["pre_send"] is not None]
    result = dict(prefixes=len(rows), observed=len(measured),
                  coverage=dict(Counter(r["coverage"] for r in rows)))
    for field in ("before_drain", "before_proof", "before_drain_no_extra_margin"):
        intervals = [r[field] for r in measured]
        result[field] = dict(nonempty=sum(a < b for a, b in intervals),
                             union_us=union_us(intervals) if measured else None)
    return result


def analyze(lines, guard_us=16, details=False):
    require(type(guard_us) is int and 0 <= guard_us <= MICRO, "invalid sensitivity margin")
    trials, reports = parse(lines)
    rows = [r for t in trials for r in prefixes(t, guard_us)]
    subsets = {
        "all": rows,
        "no_upper_bounds": [r for r in rows if not r["upper_bound"]],
        "no_blocks": [r for r in rows if not r["blocked"]],
        "no_queue_waits": [r for r in rows if not r["prior_or_current_wait_mask"]],
        "no_prefix_flags": [r for r in rows if not (r["upper_bound"] or r["blocked"]
                                                    or r["prior_or_current_wait_mask"])],
        "no_call_flags": [r for r in rows if not r["flags_anywhere_in_call"]],
    }
    result = dict(
        scope="Unscored static replay of recorded split timing only. No earlier release is authorized.",
        limitations=[
            "Readiness is the ordered prefix maximum clamped to call entry. Proof follows the full drain.",
            "Only first observed reporting spans are available. Previous reach is a marker, never a fence.",
            "Wait masks and blocked flags report observed events. Missing flags cannot prove independence.",
            "Calibration uses the full bracket plus clock resolution and a chosen margin per edge. Residual error is unknown.",
            "Coverage counters can race reporting. Pending, expired and unobserved work are excluded from intervals.",
            "Overlaps can contain unmarked work. Nested windows and sensitivity subsets must not be added.",
        ],
        reports=len(reports), coverage=reports[-1],
        racing_snapshots=sum(bool(r["selected_minus_expected"] or r["selected_minus_accounted"]) for r in reports),
        matched_calls=len(trials), observed_groups=sum(len(t.groups) for t in trials),
        frame_regressions=sum(a.frame > b.frame for a, b in zip(trials, trials[1:])),
        frequency_hz=trials[0].hz if trials else None, extra_clock_guard_us=guard_us,
        total_margin_per_edge_us=margin(trials[0].hz, guard_us) if trials else None,
        wait_masks=dict(Counter(str(r["prior_or_current_wait_mask"]) for r in rows)),
        sensitivity={k: summary(v) for k, v in subsets.items()},
    )
    if details:
        result.update(prefixes=rows, snapshots=reports)
    return result


def study(folder, guard_us=16, details=False):
    require(not (folder/"INVALID.txt").exists(), "run explicitly invalidated")
    receipt = folder/"run.json"
    if receipt.exists():
        data = json.loads(receipt.read_text(encoding="utf-8-sig"))
        require(isinstance(data, dict) and isinstance(data.get("env"), dict), "missing environment receipt")
        env = data["env"]
        require(env.get("LARP_PREFIX_TIMES") == "1" and env.get("LARP_CARD_TIMES") not in (None, "", "0"),
                "receipt does not enable prefix and queue timing")
    with (folder/"launcher.log").open(encoding="utf-8-sig") as lines:
        return analyze(lines, guard_us, details)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("folder", type=Path)
    cli.add_argument("--guard-us", type=int, default=16, help="additional per-edge timing margin in microseconds")
    cli.add_argument("--details", action="store_true", help="include per-prefix intervals and coverage snapshots")
    args = cli.parse_args()
    try:
        result = study(args.folder, args.guard_us, args.details)
        print(json.dumps(result, indent=2, allow_nan=False))
    except (ValueError, OSError, RecursionError) as exc:
        cli.error(str(exc))


if __name__ == "__main__":
    main()
