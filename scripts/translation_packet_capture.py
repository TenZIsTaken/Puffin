"""Check a private .vkp deferred draw window and model both indirect packet policies."""

from collections import Counter
from dataclasses import dataclass
from pathlib import Path
import argparse
import json
import struct

from translation_root_packets import Context, Draw, Heap, Packet, Root, compile_packets, verify


COUNT = 2048
MAX_BYTES = 20 + COUNT * (20 + 20 + 11 * 8 + 64 * 8) + 32
GAPS = ("continue", "chunk", "barrier", "query", "fixed_state", "other_command", "previous_rejected",
        "recording", "pipeline", "signature", "heap", "descriptors", "resources", "input", "preparation")
REJECTS = ("accepted", "not_drawn", "abandoned", "unexpected", "special_draw", "pipeline", "query",
           "writable", "indirect_reads", "sampler", "replacement_or_indexed", "signature", "missing",
           "alignment", "heap", "descriptor", "generation", "input", "targets")
KINDS = ("", "constants", "cbv", "raw_srv", "single_srv", "fixed_table")


@dataclass(frozen=True)
class Sample:
    ordinal: int
    chunk: int
    gap: str
    result: str
    attempts: int
    setters: int
    event: object


def parse(data):
    import blake3
    if not 52 <= len(data) <= MAX_BYTES or blake3.blake3(data[:-32]).digest() != data[-32:]:
        raise ValueError("invalid packet capture length or digest")
    offset = 0

    def read(fmt):
        nonlocal offset
        layout = struct.Struct("<" + fmt)
        if offset + layout.size > len(data) - 32:
            raise ValueError("truncated packet capture")
        result = layout.unpack_from(data, offset)
        offset += layout.size
        return result

    magic, skip, count = read("8sQI")
    if magic != b"PFRPKT01" or count != COUNT or skip + count >= 2**64:
        raise ValueError("unknown or incomplete packet window")
    samples = []
    seen = set()
    previous_stamp = previous_layout = None
    run = 0
    next_token = 1
    for _ in range(count):
        n, chunk, gap, reason, argc, size, attempts, setters = read("IQ4BHH")
        if (n >= count or n in seen or not chunk or gap >= len(GAPS) or reason >= len(REJECTS)
                or argc not in (4, 5) or size > 64 or setters > attempts
                or bool(size) != (reason == 0)):
            raise ValueError("invalid draw metadata")
        seen.add(n)
        new_chunk = not samples or chunk != samples[-1].chunk
        if samples and (chunk, n) <= (samples[-1].chunk, samples[-1].ordinal):
            raise ValueError("events are not in recording order")
        if new_chunk != (gap == 1):
            raise ValueError("missing or spurious chunk boundary")
        if new_chunk:
            next_token = 1
        elif (samples[-1].result != "accepted") != (gap == 6):
            raise ValueError("missing or spurious rejection boundary")
        args = read("IIIiI" if argc == 5 else "IIII")
        if reason:
            # Preserve an unambiguous checkpoint for each direct fallback.
            event = (chunk, n, REJECTS[reason], args)
        else:
            stamp = read("11Q")
            recording, generation, live = stamp[:3]
            if not args[0] or not args[1] or attempts != size or generation >= 2**32:
                raise ValueError("incomplete resolved draw")
            layout, roots, values = [], [], []
            stages = set()
            for _ in range(size):
                kind, stage, width, detail = read("4B")
                if (not 1 <= kind < len(KINDS) or stage > 1 or not 1 <= width <= 64
                        or kind != 1 and width != 1 or kind < 4 and detail
                        or kind == 4 and (detail & 127) not in (1, 2, 4, 5, 6, 7, 10, 11)
                        or kind == 5 and not detail):
                    raise ValueError("unsupported root parameter")
                layout.append((kind, stage, width, detail))
                roots.append(Root(KINDS[kind], width, ("vs", "ps")[stage]))
                words = read(f"{width}I")
                word = words[0]
                if kind == 1:
                    if stage in stages:
                        raise ValueError("duplicate constant block")
                    stages.add(stage)
                    values.append(words)
                elif kind in (2, 3):
                    if not 0 < word <= next_token:
                        raise ValueError("invalid address token")
                    next_token += word == next_token
                    values.append(word * 256)
                else:
                    if not live or word + (detail if kind == 5 else 1) >= 2**32:
                        raise ValueError("unowned or overflowing descriptor")
                    # Normalized descriptor handle. Heap.index gives exactly
                    # the real index. The Rust producer checked each slot's
                    # ownership in the physical heap, including bundle tails.
                    values.append(1 + word)
            if sum(s.cost for s in roots) > 64:
                raise ValueError("root budget exceeded")
            if gap:
                run += 1
            elif stamp != previous_stamp or layout != previous_layout or len(samples[-1].event.args) != argc:
                raise ValueError("uncut generation, signature or draw kind change")
            # The producer compared each real identity. This context token
            # also changes at every command or preparation hazard.
            ctx = Context(recording, run, run, Heap(run, live, 1, 1, 2**32 - 1), run, (run,), (run,), (run,))
            event = Draw(ctx, tuple(roots), tuple(values), args, True)
            if not gap and setters != sum(a != b for a, b in zip(samples[-1].event.values, values)):
                raise ValueError("resolved root differences disagree with actual setters")
            previous_stamp, previous_layout = stamp, layout
        samples.append(Sample(n, chunk, GAPS[gap], REJECTS[reason], attempts, setters, event))
    if offset != len(data) - 32:
        raise ValueError("trailing payload")
    return skip, samples


def policy(samples, indexed):
    stream = [s.event for s in samples]
    plan = compile_packets(stream, indexed=indexed)
    verify(stream, plan)
    packets, at, observed = [], 0, 0
    for command in plan:
        if not isinstance(command, Packet):
            at += 1
            continue
        rows = samples[at:at + command.count]
        if any(s.result != "accepted" for s in rows) or any(s.gap != "continue" for s in rows[1:]):
            raise ValueError("packet crossed a hard boundary")
        calls = sum(1 + s.setters for s in rows)
        if calls != command.direct_call_floor + rows[0].setters:
            raise ValueError("incorrect direct call floor")
        observed += calls
        packets.append(command)
        at += command.count
    modeled = sum(p.host_calls for p in packets)
    floor = sum(p.direct_call_floor for p in packets)
    return dict(packets=len(packets), packet_sizes=dict(sorted(Counter(p.count for p in packets).items())),
                packed_draws=sum(p.count for p in packets),
                packed_with_indexed_tables=sum(p.count for p in packets if p.indexed_tables),
                argument_bytes=sum(len(p.data) for p in packets),
                observed_draw_and_root_calls_for_packed_rows=observed,
                direct_call_floor_for_packed_rows=floor, modeled_calls_including_restores=modeled,
                modeled_calls_saved_vs_floor=floor - modeled)


def report(data):
    skip, samples = parse(data)
    accepted = [s for s in samples if s.result == "accepted"]
    return dict(scope="recorded deferred direct draw attempts, before submission", skip=skip, count=len(samples),
                chunks=sum(s.gap == "chunk" for s in samples), outcomes=dict(Counter(s.result for s in samples)),
                boundaries=dict(Counter(s.gap for s in samples if s.gap != "continue")),
                attempts_in_accepted=sum(s.attempts for s in accepted), setters_in_accepted=sum(s.setters for s in accepted),
                single_srv_roots_in_accepted=sum(r.kind == "single_srv" for s in accepted for r in s.event.shape),
                original=policy(samples, False), indexed_singles=policy(samples, True))


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("capture", type=Path)
    path = cli.parse_args().capture
    try:
        with path.open("rb") as file:
            print(json.dumps(report(file.read(MAX_BYTES + 1)), indent=2))
    except (OSError, ValueError, ModuleNotFoundError) as e:
        cli.error(str(e))
